use crate::export::nodes_to_clash_proxies;
use crate::kernel::find_mihomo_executable;
use crate::models::Node;
use anyhow::{anyhow, Context, Result};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{json, Value};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use uuid::Uuid;

pub use crate::constants::network::{PROXY_CONNECTIVITY_FALLBACK_URL, PROXY_CONNECTIVITY_TEST_URL};
/// Concurrent delay probes through the single shared Mihomo instance. Each probe is a
/// TLS request to generate_204 through a real proxy. Kept moderate: too many concurrent
/// real-proxy connections saturate consumer NICs/routers.
const PROXY_CONCURRENCY: usize = 96;
const MIHOMO_BATCH_CONCURRENCY: usize = 2;
/// Concurrent `mihomo -t` config validations while isolating invalid proxies.
const VALIDATE_CONCURRENCY: usize = 8;

#[derive(Debug, Clone)]
pub struct ProxyProbeResult {
    pub id: String,
    pub ok: bool,
    pub latency_ms: Option<i64>,
    pub message: String,
}

#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub struct ProxyProbeProgress {
    pub done: usize,
    pub total: usize,
    pub ok: usize,
    pub fail: usize,
    pub elapsed: Duration,
    pub batch_index: Option<usize>,
    pub batch_total: Option<usize>,
}

#[derive(Clone)]
struct PreparedProxy {
    index: usize,
    id: String,
    name: String,
    config: Value,
}

/// 「常驻内核」打开时一批装下的节点数：一个内核实例装下整轮候选，只付一次冷启动。
pub const PERSISTENT_MIHOMO_BATCH_SIZE: usize = 8192;
/// `vpcore test` 单批最大节点数（与内部 32 并发匹配，避免单批过大无进度或整批超时）。
pub const VPCORE_MAX_BATCH_SIZE: usize = 64;
const CHAIN_ENTRY_PROXY_NAME: &str = "__vproxy_chain_entry__";

fn prepare_chain_entry_and_wire(
    entry: &Node,
    prepared: &mut [PreparedProxy],
) -> Result<Option<Value>> {
    if prepared.iter().all(|proxy| proxy.id == entry.id) {
        return Ok(None);
    }
    let mut entry_cfg = nodes_to_clash_proxies(std::slice::from_ref(entry))
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("链式测速前置节点暂不支持转换为代理配置: {}", entry.protocol))?;
    if let Some(obj) = entry_cfg.as_object_mut() {
        obj.insert("name".into(), json!(CHAIN_ENTRY_PROXY_NAME));
    }
    for proxy in prepared.iter_mut() {
        if proxy.id == entry.id {
            continue;
        }
        if let Some(obj) = proxy.config.as_object_mut() {
            obj.insert("dialer-proxy".into(), json!(CHAIN_ENTRY_PROXY_NAME));
        }
        crate::proxy::compiler::mihomo::adjust_nested_tunnel_chain(&entry_cfg, &mut proxy.config);
    }
    Ok(Some(entry_cfg))
}

pub async fn verify_nodes_with_mihomo_progress_limited(
    nodes: Vec<Node>,
    timeout: Duration,
    progress: Option<impl Fn(ProxyProbeProgress) + Send + Sync>,
    network_limit: Arc<Semaphore>,
    batch_size: usize,
    conditional_isolation: bool,
    test_url: Option<String>,
) -> Result<Vec<ProxyProbeResult>> {
    verify_nodes_with_mihomo_progress_limited_with_chain(
        nodes,
        timeout,
        progress,
        network_limit,
        batch_size,
        conditional_isolation,
        test_url,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn verify_nodes_with_mihomo_progress_limited_with_chain(
    nodes: Vec<Node>,
    timeout: Duration,
    progress: Option<impl Fn(ProxyProbeProgress) + Send + Sync>,
    network_limit: Arc<Semaphore>,
    batch_size: usize,
    conditional_isolation: bool,
    test_url: Option<String>,
    chain_entry: Option<Node>,
) -> Result<Vec<ProxyProbeResult>> {
    if nodes.is_empty() {
        return Ok(Vec::new());
    }
    let mihomo = find_mihomo_executable().ok_or_else(|| {
        anyhow!("未找到 mihomo.exe；请设置 MIHOMO_PATH，或将 Mihomo 放到 bin/mihomo/mihomo.exe")
    })?;
    let total = nodes.len();
    let started = tokio::time::Instant::now();
    let batches = nodes
        .chunks(batch_size.max(1))
        .map(|batch| batch.to_vec())
        .collect::<Vec<_>>();
    let batch_total = batches.len();
    let mut batches = batches.into_iter();
    let mut tasks = JoinSet::new();
    let mut results = Vec::with_capacity(total);
    let batch_concurrency = if network_limit.available_permits() <= 32 {
        1
    } else {
        MIHOMO_BATCH_CONCURRENCY
    };
    let mut completed_batches = 0usize;
    loop {
        while tasks.len() < batch_concurrency {
            let Some(batch) = batches.next() else { break };
            let ids = batch.iter().map(|node| node.id.clone()).collect::<Vec<_>>();
            let mihomo = mihomo.clone();
            let network_limit = network_limit.clone();
            let test_url = test_url.clone();
            let chain_entry = chain_entry.clone();
            tasks.spawn(async move {
                let outcome = verify_nodes_with_mihomo_path(
                    batch,
                    timeout,
                    &mihomo,
                    None::<fn(ProxyProbeProgress)>,
                    network_limit,
                    conditional_isolation,
                    test_url,
                    chain_entry.as_ref(),
                )
                .await;
                (ids, outcome)
            });
        }
        let Some(joined) = tasks.join_next().await else {
            break;
        };
        let (ids, outcome) = joined.map_err(|error| anyhow!("Mihomo 测速批次失败: {error}"))?;
        match outcome {
            Ok(mut batch_results) => results.append(&mut batch_results),
            Err(error) => results.extend(ids.into_iter().map(|id| ProxyProbeResult {
                id,
                ok: false,
                latency_ms: None,
                message: format!("Mihomo 测速批次失败: {error}"),
            })),
        }
        completed_batches += 1;
        if let Some(progress) = progress.as_ref() {
            let ok = results.iter().filter(|result| result.ok).count();
            progress(ProxyProbeProgress {
                done: results.len(),
                total,
                ok,
                fail: results.len().saturating_sub(ok),
                elapsed: started.elapsed(),
                batch_index: Some(completed_batches),
                batch_total: Some(batch_total),
            });
        }
    }
    Ok(results)
}

pub async fn verify_nodes_with_vpcore_progress_limited(
    nodes: Vec<Node>,
    timeout: Duration,
    progress: Option<impl Fn(ProxyProbeProgress) + Send + Sync>,
    network_limit: Arc<Semaphore>,
    batch_size: usize,
    conditional_isolation: bool,
    test_url: Option<String>,
) -> Result<Vec<ProxyProbeResult>> {
    verify_nodes_with_vpcore_progress_limited_with_chain(
        nodes,
        timeout,
        progress,
        network_limit,
        batch_size,
        conditional_isolation,
        test_url,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn verify_nodes_with_vpcore_progress_limited_with_chain(
    nodes: Vec<Node>,
    timeout: Duration,
    progress: Option<impl Fn(ProxyProbeProgress) + Send + Sync>,
    network_limit: Arc<Semaphore>,
    batch_size: usize,
    conditional_isolation: bool,
    test_url: Option<String>,
    chain_entry: Option<Node>,
) -> Result<Vec<ProxyProbeResult>> {
    if nodes.is_empty() {
        return Ok(Vec::new());
    }
    let vpcore = crate::kernel::find_kernel_executable(crate::kernel::KernelKind::VpCore)
        .ok_or_else(|| {
            anyhow!(
                "未找到 {}；请先下载或在 data/kernels/vpcore/ 放置 VP-Core 内核",
                crate::kernel::KernelKind::VpCore.executable_name()
            )
        })?;
    let total = nodes.len();
    let started = tokio::time::Instant::now();
    let effective_batch_size = batch_size.clamp(1, VPCORE_MAX_BATCH_SIZE);
    let initial_available_permits = network_limit.available_permits();
    let batch_concurrency = vpcore_batch_concurrency(initial_available_permits);
    let permit_cap = initial_available_permits.max(1);

    // 将普通节点与冷启动 UDP/QUIC 节点分开分批，防止 1 条 WireGuard/Hysteria2 节点拖长同批 63 条 TCP 节点的超时。
    let mut batches: Vec<Vec<(usize, Node)>> = Vec::new();
    if chain_entry.is_some() {
        let indexed: Vec<(usize, Node)> = nodes.into_iter().enumerate().collect();
        for chunk in indexed.chunks(effective_batch_size) {
            batches.push(chunk.to_vec());
        }
    } else {
        let mut normal = Vec::new();
        let mut cold_udp = Vec::new();
        for (idx, node) in nodes.into_iter().enumerate() {
            if is_cold_start_udp_protocol(node.protocol.trim()) {
                cold_udp.push((idx, node));
            } else {
                normal.push((idx, node));
            }
        }
        for chunk in normal.chunks(effective_batch_size) {
            batches.push(chunk.to_vec());
        }
        for chunk in cold_udp.chunks(effective_batch_size) {
            batches.push(chunk.to_vec());
        }
    }

    let batch_total = batches.len();
    let mut batches = batches.into_iter();
    let mut tasks = JoinSet::new();
    let mut ordered_results: Vec<Option<ProxyProbeResult>> = vec![None; total];
    let mut done_count = 0usize;
    let mut ok_count = 0usize;
    let mut completed_batches = 0usize;
    loop {
        while tasks.len() < batch_concurrency {
            let Some(batch) = batches.next() else { break };
            let vpcore = vpcore.clone();
            let network_limit = network_limit.clone();
            let test_url = test_url.clone();
            let chain_entry = chain_entry.clone();
            tasks.spawn(async move {
                run_vpcore_batch_isolated(
                    batch,
                    timeout,
                    &vpcore,
                    network_limit,
                    permit_cap,
                    conditional_isolation,
                    test_url,
                    chain_entry.as_ref(),
                )
                .await
            });
        }
        let Some(joined) = tasks.join_next().await else {
            break;
        };
        let batch_outcome = joined.map_err(|error| anyhow!("VP-Core 测速批次失败: {error}"))?;
        let batch_items = match batch_outcome {
            Ok(items) => items,
            Err(err) => {
                tasks.abort_all();
                return Err(err);
            }
        };
        for (orig_idx, res) in batch_items {
            if ordered_results[orig_idx].is_none() {
                done_count += 1;
                if res.ok {
                    ok_count += 1;
                }
            }
            ordered_results[orig_idx] = Some(res);
        }
        completed_batches += 1;
        if let Some(progress) = progress.as_ref() {
            progress(ProxyProbeProgress {
                done: done_count,
                total,
                ok: ok_count,
                fail: done_count.saturating_sub(ok_count),
                elapsed: started.elapsed(),
                batch_index: Some(completed_batches),
                batch_total: Some(batch_total),
            });
        }
    }
    Ok(ordered_results.into_iter().flatten().collect())
}

fn vpcore_batch_concurrency(available_permits: usize) -> usize {
    (available_permits / 32).clamp(1, 3)
}

fn is_vpcore_fatal_error(err: &anyhow::Error) -> bool {
    let msg = err.to_string();
    msg.contains("不支持原生批量测速参数")
        || msg.contains("执行 vpcore test 失败")
        || msg.contains("链式测速前置节点")
}

#[allow(clippy::too_many_arguments)]
async fn run_vpcore_batch_isolated(
    batch: Vec<(usize, Node)>,
    timeout: Duration,
    vpcore: &Path,
    network_limit: Arc<Semaphore>,
    permit_cap: usize,
    conditional_isolation: bool,
    test_url: Option<String>,
    chain_entry: Option<&Node>,
) -> Result<Vec<(usize, ProxyProbeResult)>> {
    let mut stack = vec![batch];
    let mut out = Vec::new();
    while let Some(chunk) = stack.pop() {
        let indices: Vec<usize> = chunk.iter().map(|(idx, _)| *idx).collect();
        let ids: Vec<String> = chunk.iter().map(|(_, n)| n.id.clone()).collect();
        let batch_nodes: Vec<Node> = chunk.iter().map(|(_, n)| n.clone()).collect();
        match verify_nodes_with_vpcore_path_capped(
            batch_nodes,
            timeout,
            vpcore,
            None::<fn(ProxyProbeProgress)>,
            network_limit.clone(),
            permit_cap,
            conditional_isolation,
            test_url.clone(),
            chain_entry,
        )
        .await
        {
            Ok(batch_results) => {
                for (orig_idx, res) in indices.into_iter().zip(batch_results) {
                    out.push((orig_idx, res));
                }
            }
            Err(err) if is_vpcore_fatal_error(&err) => return Err(err),
            Err(_) if chunk.len() > 1 => {
                let mid = chunk.len() / 2;
                let mut left = chunk;
                let right = left.split_off(mid);
                stack.push(right);
                stack.push(left);
            }
            Err(err) => {
                for (orig_idx, id) in indices.into_iter().zip(ids) {
                    out.push((
                        orig_idx,
                        ProxyProbeResult {
                            id,
                            ok: false,
                            latency_ms: None,
                            message: format!("VP-Core 测速批次失败: {err}"),
                        },
                    ));
                }
            }
        }
    }
    Ok(out)
}

struct TempDirGuard(std::path::PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn effective_vpcore_probe_timeout(
    timeout: Duration,
    prepared: &[PreparedProxy],
    has_chain: bool,
) -> Duration {
    let has_cold_tunnel = has_chain
        || prepared.iter().any(|p| {
            p.config
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(is_cold_start_udp_protocol)
        });
    if has_cold_tunnel {
        timeout.max(Duration::from_millis(5_000))
    } else {
        timeout
    }
}

/// 为 `vpcore test` 构造独立测速配置：
/// - 显式开启 `unified-delay: true`，与 Mihomo 对齐仅统计暖连接 HTTP 往返而非冷建连握手；
/// - 显式启用 `dns.enable` + `dns.ipv6` + `default-nameserver` / `proxy-server-nameserver`，
///   确保纯 UDP 直连解析节点域名（避免无 default-nameserver 时退回系统 DNS 拿到宿主 TUN Fake-IP 导致全超时）。
fn build_vpcore_probe_config(prepared: &[PreparedProxy], chain_entry: Option<&Value>) -> Value {
    let member_names: Vec<String> = prepared.iter().map(|p| p.name.clone()).collect();
    let mut proxies_val: Vec<Value> = prepared.iter().map(|p| p.config.clone()).collect();
    if let Some(entry_cfg) = chain_entry {
        proxies_val.push(entry_cfg.clone());
    }
    json!({
        "mixed-port": 0,
        "mode": "rule",
        "ipv6": true,
        "unified-delay": true,
        "dns": {
            "enable": true,
            "ipv6": true,
            "default-nameserver": ["223.5.5.5", "119.29.29.29", "8.8.8.8"],
            "proxy-server-nameserver": ["223.5.5.5", "119.29.29.29"],
            "nameserver": ["223.5.5.5", "119.29.29.29"],
            "fallback": ["1.1.1.1", "8.8.8.8"],
        },
        "proxies": proxies_val,
        "proxy-groups": [{
            "name": "PROBE_ALL",
            "type": "select",
            "proxies": member_names,
        }],
        "rules": ["MATCH,PROBE_ALL"],
    })
}

fn vpcore_cli_timeout_ms(effective_timeout: Duration) -> u64 {
    // vpcore `probe_plan` 会把总预算按 0.7 / 0.3 拆给主目标与备用目标；
    // 这里按 10/7 上浮传参，确保主目标获得与 Mihomo 等同的完整单次超时预算。
    u64::try_from(effective_timeout.as_millis())
        .unwrap_or(u64::MAX)
        .saturating_mul(10)
        .div_ceil(7)
        .clamp(500, 30_000)
}

fn prepare_vpcore_chain_entry_and_wire(
    entry: &Node,
    prepared: &mut [PreparedProxy],
) -> Result<Option<Value>> {
    if prepared.iter().all(|proxy| proxy.id == entry.id) {
        return Ok(None);
    }
    let mut entry_cfg = nodes_to_clash_proxies(std::slice::from_ref(entry))
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("链式测速前置节点暂不支持转换为代理配置: {}", entry.protocol))?;
    if let Some(obj) = entry_cfg.as_object_mut() {
        obj.insert("name".into(), json!(CHAIN_ENTRY_PROXY_NAME));
        // 先清洗前置节点（补齐 WireGuard address/ip 与 MTU 裁剪）再做嵌套隧道参数调整
        crate::proxy::compiler::vp_core::sanitize_vpcore_proxy_in_place(obj, false);
    }
    if !crate::proxy::compiler::vp_core::vpcore_supports_proxy(&entry_cfg) {
        return Err(anyhow!(
            "链式测速前置节点不被 VP-Core 支持: {} ({})",
            entry.name,
            entry.protocol
        ));
    }
    for proxy in prepared.iter_mut() {
        if proxy.id == entry.id {
            continue;
        }
        if let Some(obj) = proxy.config.as_object_mut() {
            obj.insert("dialer-proxy".into(), json!(CHAIN_ENTRY_PROXY_NAME));
        }
        crate::proxy::compiler::mihomo::adjust_nested_tunnel_chain(&entry_cfg, &mut proxy.config);
    }
    Ok(Some(entry_cfg))
}

fn parse_vpcore_test_stdout_json(
    stdout_str: &str,
) -> std::result::Result<std::collections::HashMap<String, Option<i64>>, serde_json::Error> {
    let trimmed = stdout_str.trim();
    if let Ok(map) = serde_json::from_str::<std::collections::HashMap<String, Option<i64>>>(trimmed)
    {
        return Ok(map);
    }
    let candidate = match (stdout_str.find('{'), stdout_str.rfind('}')) {
        (Some(start), Some(end)) if start <= end => &stdout_str[start..=end],
        _ => trimmed,
    };
    serde_json::from_str(candidate)
}

fn vpcore_batch_budget(node_count: usize, cli_timeout_ms: u64) -> Duration {
    let waves = (node_count.max(1).div_ceil(32) as u32).max(1);
    let per_wave = Duration::from_millis(cli_timeout_ms);
    per_wave
        .saturating_mul(waves.saturating_add(1))
        .saturating_add(Duration::from_secs(20))
        .max(Duration::from_secs(60))
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
async fn verify_nodes_with_vpcore_path(
    nodes: Vec<Node>,
    timeout: Duration,
    vpcore: &Path,
    progress: Option<impl Fn(ProxyProbeProgress) + Send + Sync>,
    network_limit: Arc<Semaphore>,
    conditional_isolation: bool,
    test_url: Option<String>,
    chain_entry: Option<&Node>,
) -> Result<Vec<ProxyProbeResult>> {
    let permit_cap = network_limit.available_permits().max(1);
    verify_nodes_with_vpcore_path_capped(
        nodes,
        timeout,
        vpcore,
        progress,
        network_limit,
        permit_cap,
        conditional_isolation,
        test_url,
        chain_entry,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn verify_nodes_with_vpcore_path_capped(
    nodes: Vec<Node>,
    timeout: Duration,
    vpcore: &Path,
    progress: Option<impl Fn(ProxyProbeProgress) + Send + Sync>,
    network_limit: Arc<Semaphore>,
    permit_cap: usize,
    _conditional_isolation: bool,
    test_url: Option<String>,
    chain_entry: Option<&Node>,
) -> Result<Vec<ProxyProbeResult>> {
    let total = nodes.len();
    let started = tokio::time::Instant::now();
    let (mut prepared, mut results) = prepare_proxies(&nodes);
    report_proxy_progress(&progress, &results, total, started.elapsed());
    if prepared.is_empty() {
        return Ok(results.into_iter().flatten().collect());
    }

    for p in &mut prepared {
        if let Some(po) = p.config.as_object_mut() {
            crate::proxy::compiler::vp_core::sanitize_vpcore_proxy_in_place(po, false);
        }
    }
    let mut supported_prepared = Vec::with_capacity(prepared.len());
    for p in prepared {
        if crate::proxy::compiler::vp_core::vpcore_supports_proxy(&p.config) {
            supported_prepared.push(p);
        } else {
            results[p.index] = Some(ProxyProbeResult {
                id: p.id,
                ok: false,
                latency_ms: None,
                message: "VP-Core 暂不支持该节点类型或传输层".to_string(),
            });
        }
    }
    let mut prepared = supported_prepared;
    report_proxy_progress(&progress, &results, total, started.elapsed());
    if prepared.is_empty() {
        return Ok(results.into_iter().flatten().collect());
    }

    let chain_entry_cfg = if let Some(entry) = chain_entry {
        prepare_vpcore_chain_entry_and_wire(entry, &mut prepared)?
    } else {
        None
    };

    let permits_needed = (prepared.len().min(32).min(permit_cap.max(1)).max(1)) as u32;
    let _permits = network_limit
        .acquire_many(permits_needed)
        .await
        .map_err(|_| anyhow!("网络并发信号量已关闭"))?;

    let work_dir = std::env::temp_dir().join(format!("vproxy-vpcore-{}", Uuid::new_v4()));
    tokio::fs::create_dir_all(&work_dir).await?;
    let _dir_guard = TempDirGuard(work_dir.clone());

    let effective_timeout =
        effective_vpcore_probe_timeout(timeout, &prepared, chain_entry_cfg.is_some());
    let config = build_vpcore_probe_config(&prepared, chain_entry_cfg.as_ref());

    let config_path = work_dir.join("config.yaml");
    tokio::fs::write(&config_path, serde_yaml::to_string(&config)?).await?;

    let timeout_ms = vpcore_cli_timeout_ms(effective_timeout);
    let mut command = Command::new(vpcore);
    command
        .env_remove("HTTP_PROXY")
        .env_remove("http_proxy")
        .env_remove("HTTPS_PROXY")
        .env_remove("https_proxy")
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .arg("test")
        .arg("-c")
        .arg(&config_path)
        .arg("--timeout")
        .arg(timeout_ms.to_string())
        .arg("--json")
        .kill_on_drop(true)
        .stdin(Stdio::null());

    if let Some(ref url) = test_url {
        command.arg("--url").arg(url);
    }

    #[cfg(windows)]
    {
        command.creation_flags(0x0800_0000);
    }

    let batch_budget = vpcore_batch_budget(prepared.len(), timeout_ms);
    let output = tokio::time::timeout(batch_budget, command.output())
        .await
        .map_err(|_| {
            anyhow!(
                "vpcore test 批次执行超时（超过 {}s）",
                batch_budget.as_secs()
            )
        })?
        .context("执行 vpcore test 失败")?;

    let stdout_str = String::from_utf8_lossy(&output.stdout);
    let stderr_str = String::from_utf8_lossy(&output.stderr);

    if !output.status.success() {
        let err_summary = if !stderr_str.trim().is_empty() {
            stderr_str.trim()
        } else {
            stdout_str.trim()
        };
        tracing::warn!(
            status = %output.status,
            error = %err_summary,
            "vpcore test 执行退出码异常"
        );
        if err_summary.contains("unexpected argument")
            || err_summary.contains("unrecognized option")
        {
            return Err(anyhow!(
                "当前 VP-Core 内核版本不支持原生批量测速参数 (--timeout/--json)，请升级 VP-Core 或切换测速内核为自动分配"
            ));
        }
        return Err(anyhow!(
            "vpcore test 执行退出码异常 ({}): {}",
            output.status,
            err_summary
        ));
    }

    let map = match parse_vpcore_test_stdout_json(&stdout_str) {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!(
                status = %output.status,
                err = %e,
                stderr = %stderr_str,
                stdout = %stdout_str,
                "vpcore test 输出非合法 JSON"
            );
            return Err(anyhow!(
                "vpcore test 输出非合法 JSON (status: {}): {e}",
                output.status
            ));
        }
    };

    for proxy in &prepared {
        let latency_opt = map.get(&proxy.name).copied().flatten();
        results[proxy.index] = Some(ProxyProbeResult {
            id: proxy.id.clone(),
            ok: latency_opt.is_some(),
            latency_ms: latency_opt,
            message: if latency_opt.is_some() {
                "OK".into()
            } else {
                "Timeout".into()
            },
        });
    }

    report_proxy_progress(&progress, &results, total, started.elapsed());
    Ok(results.into_iter().flatten().collect())
}

#[allow(clippy::too_many_arguments)]
async fn verify_nodes_with_mihomo_path(
    nodes: Vec<Node>,
    timeout: Duration,
    mihomo: &Path,
    progress: Option<impl Fn(ProxyProbeProgress) + Send + Sync>,
    network_limit: Arc<Semaphore>,
    conditional_isolation: bool,
    test_url: Option<String>,
    chain_entry: Option<&Node>,
) -> Result<Vec<ProxyProbeResult>> {
    let total = nodes.len();
    let started = tokio::time::Instant::now();
    let (mut prepared, mut results) = prepare_proxies(&nodes);
    report_proxy_progress(&progress, &results, total, started.elapsed());
    if prepared.is_empty() {
        return Ok(results.into_iter().flatten().collect());
    }

    let chain_entry_cfg = if let Some(entry) = chain_entry {
        prepare_chain_entry_and_wire(entry, &mut prepared)?
    } else {
        None
    };

    let work_dir = std::env::temp_dir().join(format!("vproxy-mihomo-{}", Uuid::new_v4()));
    tokio::fs::create_dir_all(&work_dir).await?;
    // 若配置了链式前置节点，先校验前置节点自身是否合法，避免批次因前置错误而误判每个候选节点
    if let Some(ref entry_cfg) = chain_entry_cfg {
        if let Some(reason) = validate_chain_entry_batch(entry_cfg, mihomo, &work_dir).await? {
            let _ = tokio::fs::remove_dir_all(&work_dir).await;
            return Err(anyhow!("链式测速前置节点配置不被支持: {reason}"));
        }
    }
    // 默认先对整批配置做 `mihomo -t` 二分隔离；开启「条件隔离」后先直接测，
    // 只把失败的节点送去二分隔离，省掉一整轮配置验证。
    let (prepared, rejected) = if conditional_isolation {
        (prepared, Vec::new())
    } else {
        isolate_invalid_proxies(prepared, chain_entry_cfg.as_ref(), mihomo, &work_dir).await?
    };
    for (proxy, reason) in rejected {
        results[proxy.index] = Some(ProxyProbeResult {
            id: proxy.id,
            ok: false,
            latency_ms: None,
            message: format!("Mihomo 配置不支持: {reason}"),
        });
    }
    report_proxy_progress(&progress, &results, total, started.elapsed());
    if prepared.is_empty() {
        let _ = tokio::fs::remove_dir_all(&work_dir).await;
        return Ok(results.into_iter().flatten().collect());
    }

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let controller_port = listener.local_addr()?.port();
    drop(listener);

    // 增量计数：每完成一个探针就把 results 全量扫两遍的话，8192 的批次要迭代
    // 一千三百万次，进度回调节本身就把测速拖平了。
    let mut done_count = results.iter().filter(|slot| slot.is_some()).count();
    let mut ok_count = results
        .iter()
        .filter(|slot| slot.as_ref().is_some_and(|result| result.ok))
        .count();

    let config = build_mihomo_config(&prepared, chain_entry_cfg.as_ref(), controller_port);
    let config_path = work_dir.join("config.yaml");
    tokio::fs::write(&config_path, serde_yaml::to_string(&config)?).await?;
    let startup_log = work_dir.join("startup.log");
    let log_file = std::fs::File::create(&startup_log)?;
    // Mihomo writes its logs to stdout; capture both streams or startup errors vanish
    // and the diagnostic degrades to a useless "未知配置错误".
    let log_stdout = log_file.try_clone()?;

    let mut command = Command::new(mihomo);
    command
        .env_remove("HTTP_PROXY")
        .env_remove("http_proxy")
        .env_remove("HTTPS_PROXY")
        .env_remove("https_proxy")
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .arg("-d")
        .arg(&work_dir)
        .arg("-f")
        .arg(&config_path)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_stdout))
        .stderr(Stdio::from(log_file));
    #[cfg(windows)]
    {
        command.creation_flags(0x0800_0000);
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("启动 {} 失败", mihomo.display()))?;
    if let Some(pid) = child.id() {
        crate::platform::assign_child_process_id(pid);
    }

    // Loading thousands of proxies into one instance can take well over 5s; scale the
    // controller wait with the proxy count so big sets are not misreported as failures.
    let startup_budget = (Duration::from_secs(8)
        + Duration::from_millis(prepared.len() as u64 * 5))
    .min(Duration::from_secs(60));
    let ready = wait_for_controller(&mut child, controller_port, startup_budget).await;
    if !ready {
        let _ = child.kill().await;
        let _ = child.wait().await;
        let detail = tokio::fs::read_to_string(&startup_log)
            .await
            .unwrap_or_default();
        let detail = compact_diagnostic(&detail);
        let _ = tokio::fs::remove_dir_all(&work_dir).await;
        return Err(anyhow!("Mihomo 启动失败: {detail}"));
    }

    let client = reqwest::Client::builder()
        .no_proxy()
        .http1_only()
        .pool_max_idle_per_host(32)
        .connect_timeout(Duration::from_secs(2))
        .timeout(timeout + Duration::from_secs(2))
        .build()?;
    let timeout_ms = timeout.as_millis().clamp(1_000, 15_000).to_string();
    let (primary_url, fallback_url) =
        crate::constants::network::resolve_probe_urls(test_url.as_deref());
    let primary_label = probe_target_label(&primary_url, "Google");
    let fallback_label = if primary_label == "Google" {
        "Cloudflare"
    } else {
        "Google"
    };
    let prepared_all = prepared.clone();
    let mut iter = prepared.into_iter();
    let mut tasks = JoinSet::new();

    loop {
        while tasks.len() < PROXY_CONCURRENCY {
            let Some(proxy) = iter.next() else {
                break;
            };
            let client = client.clone();
            let timeout_ms = timeout_ms.clone();
            let network_limit = network_limit.clone();
            let primary_url = primary_url.clone();
            let fallback_url = fallback_url.clone();
            tasks.spawn(async move {
                let _permit = match network_limit.acquire_owned().await {
                    Ok(permit) => permit,
                    Err(_) => {
                        return (
                            proxy.index,
                            ProxyProbeResult {
                                id: proxy.id,
                                ok: false,
                                latency_ms: None,
                                message: "测速并发控制已关闭".into(),
                            },
                        );
                    }
                };
                let encoded = utf8_percent_encode(&proxy.name, NON_ALPHANUMERIC);
                let url = format!("http://127.0.0.1:{controller_port}/proxies/{encoded}/delay");
                let proxy_type = proxy
                    .config
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let is_cold_tunnel = is_cold_start_udp_protocol(proxy_type)
                    || proxy.config.get("dialer-proxy").is_some();
                let mut outcome = probe_mihomo_target(
                    &client,
                    &url,
                    timeout_ms.as_str(),
                    &primary_url,
                    primary_label,
                )
                .await;
                if outcome.is_err() && primary_url != fallback_url {
                    // 交叉探活：主目标探测失败时（无论阻断还是超时），走备用探测交叉复验
                    if let Ok(cf_res) = probe_mihomo_target(
                        &client,
                        &url,
                        timeout_ms.as_str(),
                        &fallback_url,
                        fallback_label,
                    )
                    .await
                    {
                        outcome = Ok(cf_res);
                    }
                }
                // 冷启动 UDP/QUIC 隧道（WireGuard / AWG / MASQUE / Hysteria / TUIC / 链式底座）：
                // 首拍可能撞上 5~7 秒的隧道首次握手而被误判为 502/超时；拉长冷握手预算再复测一次。
                if outcome.is_err() && is_cold_tunnel {
                    let cold_budget_ms = timeout
                        .as_millis()
                        .max(8_000)
                        .clamp(8_000, 15_000)
                        .to_string();
                    if let Ok(warm_res) = probe_mihomo_target(
                        &client,
                        &url,
                        cold_budget_ms.as_str(),
                        &primary_url,
                        primary_label,
                    )
                    .await
                    {
                        outcome = Ok(warm_res);
                    }
                }
                // 二次复测取最小值：P2P 型网络（URnetwork 等）首次连接含组网协商，
                // 冷路径首响应 1~2.5s、暖路径 ~0.6s——取两次最小值更贴近真实可用延迟。
                // 只对首测偏慢（>500ms，冷路径特征）的节点复测：快节点不付双倍时间，
                // 大库测速总时长基本不变。
                if let Ok((delay, target_label)) = outcome {
                    if delay > 500 {
                        let target_url = if target_label == fallback_label {
                            &fallback_url
                        } else {
                            &primary_url
                        };
                        if let Ok((second, _)) = probe_mihomo_target(
                            &client,
                            &url,
                            timeout_ms.as_str(),
                            target_url,
                            target_label,
                        )
                        .await
                        {
                            outcome = Ok((delay.min(second), target_label));
                        }
                    }
                }
                let result = match outcome {
                    Ok((delay, target)) => ProxyProbeResult {
                        id: proxy.id,
                        ok: true,
                        latency_ms: Some(delay),
                        message: format!("{delay} ms (真实代理 · {target})"),
                    },
                    Err(error) => ProxyProbeResult {
                        id: proxy.id,
                        ok: false,
                        latency_ms: None,
                        message: format!("真实代理测试失败: {error}"),
                    },
                };
                (proxy.index, result)
            });
        }

        let Some(joined) = tasks.join_next().await else {
            break;
        };
        if let Ok((index, result)) = joined {
            let was_ok = result.ok;
            results[index] = Some(result);
            done_count += 1;
            if was_ok {
                ok_count += 1;
            }
            emit_proxy_progress(&progress, done_count, ok_count, total, started.elapsed());
        }
    }

    let _ = child.kill().await;
    let _ = child.wait().await;

    if conditional_isolation {
        let failed: Vec<PreparedProxy> = prepared_all
            .iter()
            .filter(|proxy| {
                results[proxy.index]
                    .as_ref()
                    .is_some_and(|result| !result.ok)
            })
            .cloned()
            .collect();
        if !failed.is_empty() {
            let (_, rejected) =
                isolate_invalid_proxies(failed, chain_entry_cfg.as_ref(), mihomo, &work_dir)
                    .await?;
            for (proxy, reason) in rejected {
                results[proxy.index] = Some(ProxyProbeResult {
                    id: proxy.id,
                    ok: false,
                    latency_ms: None,
                    message: format!("Mihomo 配置不支持: {reason}"),
                });
            }
        }
    }
    let _ = tokio::fs::remove_dir_all(&work_dir).await;

    if results.len() != total || results.iter().any(Option::is_none) {
        return Err(anyhow!("真实代理测试结果数量不一致"));
    }
    Ok(results.into_iter().flatten().collect())
}

async fn probe_single_http_204(
    client: &reqwest::Client,
    target_url: &str,
    target_name: &'static str,
) -> std::result::Result<i64, String> {
    let started = tokio::time::Instant::now();
    let response = client
        .get(target_url)
        .send()
        .await
        .map_err(|error| format!("{target_name}: {error}"))?;
    let status = response.status();
    let _ = response.bytes().await;
    if status == reqwest::StatusCode::NO_CONTENT {
        Ok(started.elapsed().as_millis().max(1) as i64)
    } else {
        Err(format!("{target_name}: HTTP {status}"))
    }
}

pub(crate) fn is_cold_start_udp_protocol(protocol: &str) -> bool {
    matches!(
        protocol.trim().to_ascii_lowercase().as_str(),
        "wireguard" | "wg" | "awg" | "masque" | "hysteria" | "hysteria2" | "hy2" | "tuic"
    )
}

/// 经本地 SOCKS5 入站对纯 IP 字面量发起一次轻量 TCP 拨号预热（默认 1.1.1.1:80）：
/// 绕过刚拉起隧道时的本地 DNS 冷启动阻塞，把握手（最高 5~7s）走通后再跑上层 HTTP 204 测速，
/// 避免把健康的 WireGuard / AWG / MASQUE 节点首拍误判成 502 死节点。
pub(crate) async fn socks5_dial_ip_warmup(
    socks_port: u16,
    target_ip: [u8; 4],
    target_port: u16,
    timeout: Duration,
) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    tokio::time::timeout(timeout, async {
        let mut stream = TcpStream::connect(("127.0.0.1", socks_port)).await.ok()?;
        stream.write_all(&[0x05, 0x01, 0x00]).await.ok()?;
        let mut greeting = [0u8; 2];
        stream.read_exact(&mut greeting).await.ok()?;
        if greeting != [0x05, 0x00] {
            return None;
        }
        let req = [
            0x05,
            0x01,
            0x00,
            0x01,
            target_ip[0],
            target_ip[1],
            target_ip[2],
            target_ip[3],
            (target_port >> 8) as u8,
            (target_port & 0xff) as u8,
        ];
        stream.write_all(&req).await.ok()?;
        let mut reply_head = [0u8; 4];
        stream.read_exact(&mut reply_head).await.ok()?;
        if reply_head[0] != 0x05 || reply_head[1] != 0x00 {
            return None;
        }
        let extra = match reply_head[3] {
            0x01 => 6,
            0x04 => 18,
            0x03 => {
                let mut len = [0u8; 1];
                stream.read_exact(&mut len).await.ok()?;
                usize::from(len[0]) + 2
            }
            _ => 0,
        };
        if extra > 0 {
            let mut tail = vec![0u8; extra];
            let _ = stream.read_exact(&mut tail).await;
        }
        Some(true)
    })
    .await
    .ok()
    .flatten()
    .unwrap_or(false)
}

/// 经本地 HTTP 代理端口探测连通性并返回统一延迟（unified-delay 口径）：
/// 1. 主目标失败回退时独立重新计时，不把主目标的超时等待算入回退延迟；
/// 2. 首轮成功后在同一 HTTP/1.1 Keep-Alive 隧道上复测一次纯 RTT，剔除冷握手耗时，
///    使 sing-box / xray / shoes 与 Mihomo `unified-delay: true`（FlClash 默认）口径一致。
pub(crate) async fn probe_http_proxy_unified_delay(
    client: &reqwest::Client,
    test_url: Option<&str>,
) -> std::result::Result<(i64, &'static str), String> {
    let (primary, fallback) = crate::constants::network::resolve_probe_urls(test_url);
    probe_http_proxy_unified_delay_urls(client, &primary, &fallback).await
}

/// 带冷启动 SOCKS5 纯 IP 拨号预热的代理延迟探测：健康/TCP 节点零额外开销，仅在
/// UDP/链式底座节点首测失败时尝试纯 IP 拨号预热握手并复测一次。
pub(crate) async fn probe_http_proxy_unified_delay_with_warmup(
    client: &reqwest::Client,
    test_url: Option<&str>,
    socks_port: Option<u16>,
    is_cold_tunnel: bool,
) -> std::result::Result<(i64, &'static str), String> {
    let (primary, fallback) = crate::constants::network::resolve_probe_urls(test_url);
    match probe_http_proxy_unified_delay_urls(client, &primary, &fallback).await {
        Ok(res) => Ok(res),
        Err(first_err) if is_cold_tunnel => {
            if let Some(port) = socks_port {
                let _ = socks5_dial_ip_warmup(port, [1, 1, 1, 1], 80, Duration::from_secs(7)).await;
            }
            probe_http_proxy_unified_delay_urls(client, &primary, &fallback)
                .await
                .map_err(|_| first_err)
        }
        Err(err) => Err(err),
    }
}

#[allow(dead_code)]
pub(crate) fn is_connection_failure(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("timeout")
        || lower.contains("timed out")
        || lower.contains("time out")
        || lower.contains("504")
        || lower.contains("connection refused")
        || lower.contains("connection reset")
        || lower.contains("reset by peer")
        || lower.contains("network is unreachable")
        || lower.contains("no route to host")
        || lower.contains("broken pipe")
        || lower.contains("eof")
        || lower.contains("proxy connection")
        || lower.contains("failed to connect")
        || lower.contains("connectex")
        || lower.contains("10060")
        || lower.contains("10061")
        || lower.contains("10054")
        || lower.contains("10065")
        || lower.contains("10051")
        || lower.contains("10053")
        || lower.contains("deadline")
}

pub(crate) fn probe_target_label(url: &str, default_if_unknown: &'static str) -> &'static str {
    let lower = url.to_ascii_lowercase();
    if lower.contains("google") || lower.contains("gstatic") {
        "Google"
    } else if lower.contains("cloudflare") || lower.contains("fallback") {
        "Cloudflare"
    } else {
        default_if_unknown
    }
}

async fn probe_http_proxy_unified_delay_urls(
    client: &reqwest::Client,
    primary_url: &str,
    fallback_url: &str,
) -> std::result::Result<(i64, &'static str), String> {
    let primary_label = probe_target_label(primary_url, "Google");
    let fallback_label = if primary_label == "Google" {
        "Cloudflare"
    } else {
        "Google"
    };
    let (first_ms, target_url, target_name) =
        match probe_single_http_204(client, primary_url, primary_label).await {
            Ok(ms) => (ms, primary_url, primary_label),
            Err(primary_err) => {
                if primary_url == fallback_url {
                    return Err(primary_err);
                }
                match probe_single_http_204(client, fallback_url, fallback_label).await {
                    Ok(ms) => (ms, fallback_url, fallback_label),
                    Err(_) => return Err(primary_err),
                }
            }
        };

    let unified_ms = match probe_single_http_204(client, target_url, target_name).await {
        Ok(warm_ms) => first_ms.min(warm_ms),
        Err(_) => first_ms,
    };
    Ok((unified_ms, target_name))
}

async fn probe_mihomo_target(
    client: &reqwest::Client,
    controller_url: &str,
    timeout_ms: &str,
    target_url: &str,
    target_name: &'static str,
) -> std::result::Result<(i64, &'static str), String> {
    let response = client
        .get(controller_url)
        .query(&[("url", target_url), ("timeout", timeout_ms)])
        .send()
        .await
        .map_err(|error| format!("{target_name}: {error}"))?;
    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        return Err(format!("{target_name}: HTTP {status} {text}"));
    }
    let body = response
        .json::<Value>()
        .await
        .map_err(|error| format!("{target_name}: {error}"))?;
    match body.get("delay").and_then(Value::as_i64) {
        Some(delay) if delay > 0 => Ok((delay, target_name)),
        _ => Err(format!("{target_name}: 未返回有效延迟")),
    }
}

fn emit_proxy_progress(
    progress: &Option<impl Fn(ProxyProbeProgress) + Send + Sync>,
    done: usize,
    ok: usize,
    total: usize,
    elapsed: Duration,
) {
    if let Some(progress) = progress {
        progress(ProxyProbeProgress {
            done,
            total,
            ok,
            fail: done.saturating_sub(ok),
            elapsed,
            batch_index: None,
            batch_total: None,
        });
    }
}

fn report_proxy_progress(
    progress: &Option<impl Fn(ProxyProbeProgress) + Send + Sync>,
    results: &[Option<ProxyProbeResult>],
    total: usize,
    elapsed: Duration,
) {
    if let Some(progress) = progress {
        let done = results.iter().filter(|result| result.is_some()).count();
        let ok = results
            .iter()
            .filter(|result| result.as_ref().is_some_and(|result| result.ok))
            .count();
        progress(ProxyProbeProgress {
            done,
            total,
            ok,
            fail: done.saturating_sub(ok),
            elapsed,
            batch_index: None,
            batch_total: None,
        });
    }
}

fn build_mihomo_config(
    prepared: &[PreparedProxy],
    chain_entry: Option<&Value>,
    controller_port: u16,
) -> Value {
    let mut proxy_configs: Vec<_> = prepared.iter().map(|proxy| proxy.config.clone()).collect();
    if let Some(entry_cfg) = chain_entry {
        proxy_configs.push(entry_cfg.clone());
    }
    let proxy_names: Vec<_> = prepared.iter().map(|proxy| proxy.name.clone()).collect();
    json!({
        "external-controller": format!("127.0.0.1:{controller_port}"),
        "secret": "",
        "allow-lan": false,
        "ipv6": false,
        "mode": "rule",
        "log-level": "warning",
        // 开启统一延迟（与 FlClash / 主流 Clash 客户端一致）：剔除协议冷握手耗时，反映真实链路 RTT
        "unified-delay": true,
        "proxies": proxy_configs,
        "proxy-groups": [{
            "name": "PROXY",
            "type": "select",
            "proxies": proxy_names
        }],
        "rules": ["MATCH,PROXY"]
    })
}

async fn validate_chain_entry_batch(
    entry_cfg: &Value,
    mihomo: &Path,
    work_dir: &Path,
) -> Result<Option<String>> {
    let dummy = PreparedProxy {
        index: 0,
        id: String::new(),
        name: CHAIN_ENTRY_PROXY_NAME.to_string(),
        config: entry_cfg.clone(),
    };
    validate_proxy_batch(&[dummy], None, mihomo, work_dir).await
}

async fn isolate_invalid_proxies(
    prepared: Vec<PreparedProxy>,
    chain_entry: Option<&Value>,
    mihomo: &Path,
    work_dir: &Path,
) -> Result<(Vec<PreparedProxy>, Vec<(PreparedProxy, String)>)> {
    let mut level = vec![prepared];
    let mut valid = Vec::new();
    let mut rejected = Vec::new();

    // Validate all batches in a level concurrently, then split only the failing
    // ones into the next level. This replaces the old fully serial descent
    // (one `mihomo -t` spawn at a time) with O(log n) bounded-parallel rounds.
    while !level.is_empty() {
        let mut next = Vec::new();
        let mut iter = level.into_iter();
        let mut tasks: JoinSet<(Vec<PreparedProxy>, Result<Option<String>>)> = JoinSet::new();
        loop {
            while tasks.len() < VALIDATE_CONCURRENCY {
                let Some(batch) = iter.next() else {
                    break;
                };
                let mihomo = mihomo.to_path_buf();
                let work_dir = work_dir.to_path_buf();
                let chain_entry = chain_entry.cloned();
                tasks.spawn(async move {
                    let outcome =
                        validate_proxy_batch(&batch, chain_entry.as_ref(), &mihomo, &work_dir)
                            .await;
                    (batch, outcome)
                });
            }

            let Some(joined) = tasks.join_next().await else {
                break;
            };
            let (mut batch, outcome) = joined.map_err(|error| anyhow!("校验任务失败: {error}"))?;
            match outcome? {
                None => valid.extend(batch),
                Some(reason) if batch.len() == 1 => {
                    rejected.push((batch.pop().expect("single proxy batch"), reason));
                }
                Some(_) => {
                    let right = batch.split_off(batch.len() / 2);
                    next.push(batch);
                    next.push(right);
                }
            }
        }
        level = next;
    }

    valid.sort_by_key(|proxy| proxy.index);
    rejected.sort_by_key(|(proxy, _)| proxy.index);
    Ok((valid, rejected))
}

async fn validate_proxy_batch(
    batch: &[PreparedProxy],
    chain_entry: Option<&Value>,
    mihomo: &Path,
    work_dir: &Path,
) -> Result<Option<String>> {
    let path = work_dir.join(format!("validate-{}.yaml", Uuid::new_v4()));
    let config = build_mihomo_config(batch, chain_entry, 0);
    tokio::fs::write(&path, serde_yaml::to_string(&config)?).await?;
    let mut command = Command::new(mihomo);
    command
        .env_remove("HTTP_PROXY")
        .env_remove("http_proxy")
        .env_remove("HTTPS_PROXY")
        .env_remove("https_proxy")
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .arg("-t")
        .arg("-d")
        .arg(work_dir)
        .arg("-f")
        .arg(&path)
        .kill_on_drop(true)
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().await?;
    let _ = tokio::fs::remove_file(path).await;
    if output.status.success() {
        return Ok(None);
    }
    let diagnostic = format!(
        "{} {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    Ok(Some(compact_diagnostic(&diagnostic)))
}

fn compact_diagnostic(diagnostic: &str) -> String {
    let text = diagnostic
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("未知配置错误");
    text.chars().take(240).collect()
}

fn prepare_proxies(nodes: &[Node]) -> (Vec<PreparedProxy>, Vec<Option<ProxyProbeResult>>) {
    let mut prepared = Vec::new();
    let mut results = vec![None; nodes.len()];
    for (index, node) in nodes.iter().enumerate() {
        let Some(mut config) = nodes_to_clash_proxies(std::slice::from_ref(node)).pop() else {
            results[index] = Some(ProxyProbeResult {
                id: node.id.clone(),
                ok: false,
                latency_ms: None,
                message: format!("Mihomo 暂不支持协议: {}", node.protocol),
            });
            continue;
        };
        let name = format!("probe-{index}-{}", node.id);
        if let Some(object) = config.as_object_mut() {
            object.insert("name".into(), json!(name));
        }
        prepared.push(PreparedProxy {
            index,
            id: node.id.clone(),
            name,
            config,
        });
    }
    (prepared, results)
}

async fn wait_for_controller(
    child: &mut tokio::process::Child,
    port: u16,
    budget: Duration,
) -> bool {
    let started = tokio::time::Instant::now();
    while started.elapsed() < budget {
        if let Ok(Some(_)) = child.try_wait() {
            return false;
        }
        if let Ok(stream) = TcpStream::connect(("127.0.0.1", port)).await {
            let _ = stream.set_zero_linger();
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

/// 自动切换挑替补前的 TCP 复检：并发拨每个候选的 `host:port`，谁先连上且
/// 上一次延迟最好就用谁（`candidates` 已按延迟从低到高排好）。
///
/// 为什么要这一步：库里那条"测通"可能已经是几小时前的。2026-10-07 实测过 ——
/// 自动切换照 08:24 的 90ms 记录切进一个端口早就不监听的 socks5，结果整个境外
/// 不通，而记录上那个节点仍是"测通"状态。
#[derive(Debug, Clone, Default)]
pub struct BackupProbeOutcome {
    pub picked: Option<(String, String, Option<u64>)>,
    pub passed_ids: Vec<(String, u64)>,
    pub failed_ids: Vec<String>,
    pub tun_unverified_fallback: bool,
}

fn select_best_passed_backup(
    nodes: &[Node],
    passed: &[(String, u64)],
    preferred_id: Option<&str>,
) -> Option<(String, String, Option<u64>)> {
    if passed.is_empty() {
        return None;
    }
    let mut ranked: Vec<(&str, u64)> = passed.iter().map(|(id, ms)| (id.as_str(), *ms)).collect();
    ranked.sort_by_key(|(_, ms)| *ms);
    let best_ms = ranked[0].1;
    let chosen_id = if let Some(pref) = preferred_id {
        ranked
            .iter()
            .find(|(id, ms)| *id == pref && *ms <= best_ms.saturating_add(150))
            .map(|(id, _)| *id)
            .unwrap_or(ranked[0].0)
    } else {
        ranked[0].0
    };
    let ms = ranked
        .iter()
        .find(|(id, _)| *id == chosen_id)
        .map(|(_, ms)| *ms);
    let name = nodes
        .iter()
        .find(|n| n.id == chosen_id)
        .map(|n| n.name.clone())
        .unwrap_or_else(|| chosen_id.to_string());
    Some((chosen_id.to_string(), name, ms))
}

fn is_controller_leaf_proxy(entry: &Value, name: &str) -> bool {
    if matches!(
        name,
        "PROXY" | "GLOBAL" | "DIRECT" | "REJECT" | "PASS" | "自动选择" | "漏网之鱼"
    ) {
        return false;
    }
    let kind = entry
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    !matches!(
        kind.as_str(),
        "selector"
            | "select"
            | "urltest"
            | "url-test"
            | "fallback"
            | "loadbalance"
            | "load-balance"
            | "relay"
            | "direct"
            | "reject"
            | "pass"
            | "compatible"
    )
}

fn is_udp_transport_protocol(protocol: &str) -> bool {
    is_cold_start_udp_protocol(protocol)
        || matches!(
            protocol.to_ascii_lowercase().as_str(),
            "juicity" | "hy" | "mieru" | "tailscale"
        )
}

async fn probe_in_kernel_candidates(
    nodes: &[Node],
    controller_port: u16,
    controller_secret: &str,
    timeout: Duration,
) -> (
    Vec<(String, u64)>,
    Vec<String>,
    std::collections::HashSet<String>,
) {
    let mut passed = Vec::new();
    let mut failed = Vec::new();
    let mut probed_ids = std::collections::HashSet::new();

    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(2000))
        .build()
    else {
        return (passed, failed, probed_ids);
    };
    let base = format!("http://127.0.0.1:{controller_port}");
    let snapshot: Value = match crate::proxy::with_controller_auth(
        client.get(format!("{base}/proxies")),
        controller_secret,
    )
    .send()
    .await
    {
        Ok(resp) if resp.status().is_success() => match resp.json().await {
            Ok(v) => v,
            Err(_) => return (passed, failed, probed_ids),
        },
        _ => return (passed, failed, probed_ids),
    };
    let Some(proxies_map) = snapshot.get("proxies").and_then(Value::as_object) else {
        return (passed, failed, probed_ids);
    };

    // 重名节点在内核里会带 `#2` / `-2` 去重后缀，只用裸名查找会误测成另一个同名节点。
    let mut name_counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for n in nodes {
        *name_counts.entry(n.name.as_str()).or_insert(0) += 1;
    }

    let targets: Vec<Node> = nodes
        .iter()
        .filter(|n| name_counts.get(n.name.as_str()).copied().unwrap_or(0) == 1)
        .filter(|n| {
            proxies_map
                .get(&n.name)
                .is_some_and(|entry| is_controller_leaf_proxy(entry, &n.name))
        })
        .cloned()
        .collect();
    if targets.is_empty() {
        return (passed, failed, probed_ids);
    }

    let timeout_ms = (timeout.as_millis() as u64).clamp(1500, 6000);
    let encoded_primary =
        utf8_percent_encode(PROXY_CONNECTIVITY_TEST_URL, NON_ALPHANUMERIC).to_string();
    let encoded_fallback =
        utf8_percent_encode(PROXY_CONNECTIVITY_FALLBACK_URL, NON_ALPHANUMERIC).to_string();
    let probe_client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(timeout_ms + 800))
        .build()
        .unwrap_or(client);
    let sem = Arc::new(Semaphore::new(6));
    let mut tasks = JoinSet::new();
    for node in targets {
        let sem = sem.clone();
        let client = probe_client.clone();
        let base = base.clone();
        let secret = controller_secret.to_string();
        let encoded_primary = encoded_primary.clone();
        let encoded_fallback = encoded_fallback.clone();
        tasks.spawn(async move {
            let Ok(_permit) = sem.acquire_owned().await else {
                return (node.id, None);
            };
            let encoded_name = utf8_percent_encode(&node.name, NON_ALPHANUMERIC).to_string();
            for encoded_url in [&encoded_primary, &encoded_fallback] {
                let url = format!(
                    "{base}/proxies/{encoded_name}/delay?timeout={timeout_ms}&url={encoded_url}"
                );
                match crate::proxy::with_controller_auth(client.get(&url), &secret)
                    .send()
                    .await
                {
                    Ok(resp) if resp.status().is_success() => {
                        let delay = resp
                            .json::<Value>()
                            .await
                            .ok()
                            .and_then(|v| v.get("delay").and_then(Value::as_u64))
                            .unwrap_or(1)
                            .max(1);
                        return (node.id, Some(Ok(delay)));
                    }
                    // 404 = 节点不在组内或内核未实现 delay 探活，不算节点死
                    Ok(resp) if resp.status() == reqwest::StatusCode::NOT_FOUND => {
                        return (node.id, None);
                    }
                    Ok(_) | Err(_) => {}
                }
            }
            (node.id, Some(Err(())))
        });
    }
    while let Some(joined) = tasks.join_next().await {
        if let Ok((id, Some(res))) = joined {
            probed_ids.insert(id.clone());
            match res {
                Ok(ms) => passed.push((id, ms)),
                Err(()) => failed.push(id),
            }
        }
    }
    (passed, failed, probed_ids)
}

async fn run_external_real_proxy_probe(
    candidates: Vec<Node>,
    active_kernel: Option<crate::kernel::KernelKind>,
    timeout: Duration,
) -> Option<Vec<ProxyProbeResult>> {
    use crate::kernel::{find_kernel_executable, KernelKind};
    let prefer_vpcore =
        active_kernel == Some(KernelKind::VpCore) || find_mihomo_executable().is_none();
    let mut order = if prefer_vpcore {
        [KernelKind::VpCore, KernelKind::Mihomo]
    } else {
        [KernelKind::Mihomo, KernelKind::VpCore]
    };
    if find_kernel_executable(order[0]).is_none() {
        order.swap(0, 1);
    }
    let test_url = Some(PROXY_CONNECTIVITY_TEST_URL.to_string());
    let mut last_rows: Option<Vec<ProxyProbeResult>> = None;
    for kind in order {
        if find_kernel_executable(kind).is_none() {
            continue;
        }
        let batch: Vec<Node> = if kind == KernelKind::VpCore {
            // 仅喂给 VP-Core 它实际支持的节点，防止单个不支持节点让整批 vpcore test 失败。
            let supported: Vec<Node> = candidates
                .iter()
                .filter(|node| {
                    crate::export::nodes_to_clash_proxies(std::slice::from_ref(node))
                        .first()
                        .is_some_and(crate::proxy::compiler::vp_core::vpcore_supports_proxy)
                })
                .cloned()
                .collect();
            if supported.is_empty() {
                continue;
            }
            supported
        } else {
            candidates.clone()
        };
        let sem = Arc::new(Semaphore::new(16));
        let res = match kind {
            KernelKind::VpCore => {
                verify_nodes_with_vpcore_progress_limited_with_chain(
                    batch,
                    timeout,
                    None::<fn(ProxyProbeProgress)>,
                    sem,
                    16,
                    false,
                    test_url.clone(),
                    None,
                )
                .await
            }
            KernelKind::Mihomo => {
                verify_nodes_with_mihomo_progress_limited_with_chain(
                    batch,
                    timeout,
                    None::<fn(ProxyProbeProgress)>,
                    sem,
                    16,
                    false,
                    test_url.clone(),
                    None,
                )
                .await
            }
            _ => continue,
        };
        if let Ok(rows) = res {
            // 若命中任何可用节点直接返回；若整批全失败，则允许继续尝试顺序里的第二个内核再复核一次。
            if rows.iter().any(|r| r.ok) {
                return Some(rows);
            }
            last_rows = Some(rows);
        }
    }
    last_rows
}

/// 故障自动切换前的真实连通性探活：
/// 1. 若运行中内核控制器可用（Mihomo / VP-Core），优先直接通过内核 `/proxies/{name}/delay`
///    探活已在组内的候选（天然绕过 TUN 路由回环、兼容 TCP 与 Hysteria2/TUIC/WG 等 UDP 协议）；
/// 2. 非 TUN 模式下，对未覆盖候选拉起临时 VP-Core/Mihomo 做真实端到端 204 握手复检
///    （淘汰“TCP 端口假通但代理根本不通”的节点，并解决 UDP 协议被裸 TCP 误判死的问题）；
/// 3. TUN 模式下若候选尚未注入内核且外部探活无法绕过 TUN 网卡，直接挑选最优未拉黑候选切换，
///    避免外发裸 TCP 被死 TUN 网卡劫持导致全军覆没、永久卡在死节点上。
pub async fn probe_backup_candidates(
    nodes: Vec<Node>,
    preferred_id: Option<&str>,
    active_kernel: Option<crate::kernel::KernelKind>,
    controller: Option<(u16, String)>,
    tun_active: bool,
    timeout: Duration,
) -> BackupProbeOutcome {
    if nodes.is_empty() {
        return BackupProbeOutcome::default();
    }

    let mut passed_ids: Vec<(String, u64)> = Vec::new();
    let mut failed_ids: Vec<String> = Vec::new();
    let mut probed_ids = std::collections::HashSet::new();

    if let Some((port, ref secret)) = controller {
        if port > 0 {
            let (p, f, seen) = probe_in_kernel_candidates(&nodes, port, secret, timeout).await;
            passed_ids.extend(p);
            failed_ids.extend(f);
            probed_ids = seen;
            if let Some(picked) = select_best_passed_backup(&nodes, &passed_ids, preferred_id) {
                return BackupProbeOutcome {
                    picked: Some(picked),
                    passed_ids,
                    failed_ids,
                    tun_unverified_fallback: false,
                };
            }
        }
    }

    let remaining: Vec<Node> = nodes
        .iter()
        .filter(|n| !probed_ids.contains(&n.id))
        .cloned()
        .collect();
    if remaining.is_empty() {
        return BackupProbeOutcome {
            picked: None,
            passed_ids,
            failed_ids,
            tun_unverified_fallback: false,
        };
    }

    if !tun_active {
        if let Some(rows) =
            run_external_real_proxy_probe(remaining.clone(), active_kernel, timeout).await
        {
            for row in rows {
                if row.ok {
                    passed_ids.push((row.id, row.latency_ms.unwrap_or(1).max(1) as u64));
                } else if !row.message.contains("跳过") && !row.message.contains("不支持") {
                    failed_ids.push(row.id);
                }
            }
            let picked = select_best_passed_backup(&nodes, &passed_ids, preferred_id);
            return BackupProbeOutcome {
                picked,
                passed_ids,
                failed_ids,
                tun_unverified_fallback: false,
            };
        }

        // 仅当机器上既无 VP-Core 又无 Mihomo 时才退回 TCP 端口复检，
        // 对纯 UDP 协议（Hysteria2/TUIC/AWG/WG/MASQUE/Juicity）保留候选避免被 TCP 误杀。
        let tcp_pool: Vec<crate::router::BackupCandidate> = remaining
            .iter()
            .filter(|n| !is_udp_transport_protocol(&n.protocol))
            .map(|n| crate::router::BackupCandidate {
                id: n.id.clone(),
                name: n.name.clone(),
                host: n.server.clone(),
                port: n.port,
                last_latency_ms: n.latency_ms.map(|ms| ms.max(0) as u64),
            })
            .collect();
        let tcp_picked = if !tcp_pool.is_empty() {
            first_reachable(tcp_pool, Duration::from_millis(2_500)).await
        } else {
            None
        };
        let picked = tcp_picked.or_else(|| {
            remaining
                .iter()
                .find(|n| is_udp_transport_protocol(&n.protocol))
                .map(|n| (n.id.clone(), n.name.clone()))
        });
        return BackupProbeOutcome {
            picked: picked.map(|(id, name)| (id, name, None)),
            passed_ids,
            failed_ids,
            tun_unverified_fallback: false,
        };
    }

    // TUN 模式且候选不在当前内核内：直接按优先级挑最优候选热切/重启，切完后再做端到端复查。
    let fallback_node = preferred_id
        .and_then(|pref| remaining.iter().find(|n| n.id == pref))
        .or_else(|| remaining.first());
    BackupProbeOutcome {
        picked: fallback_node.map(|n| (n.id.clone(), n.name.clone(), None)),
        passed_ids,
        failed_ids,
        tun_unverified_fallback: true,
    }
}

pub async fn first_reachable(
    candidates: Vec<crate::router::BackupCandidate>,
    timeout: std::time::Duration,
) -> Option<(String, String)> {
    use tokio::net::TcpStream;
    use tokio::task::JoinSet;
    let mut tasks = JoinSet::new();
    for (index, node) in candidates.into_iter().enumerate() {
        tasks.spawn(async move {
            let host = node.host.clone();
            let reachable =
                match tokio::time::timeout(timeout, TcpStream::connect((host.as_str(), node.port)))
                    .await
                {
                    Ok(Ok(stream)) => {
                        let _ = stream.set_zero_linger();
                        true
                    }
                    _ => false,
                };
            (index, node, reachable)
        });
    }
    let mut results = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        if let Ok(row) = joined {
            results.push(row);
        }
    }
    results.sort_by_key(|(index, _, _)| *index);
    results
        .into_iter()
        .find(|(_, _, reachable)| *reachable)
        .map(|(_, node, _)| (node.id, node.name))
}

/// 为单节点拉起独立的临时 Mihomo 代理（开放本地 mixed-port 端口）。
/// 用于单节点下载带宽测速与网络测速，绝不污染或切换主代理活动节点。
pub struct SingleNodeProbeProxy {
    child: tokio::process::Child,
    pub mixed_port: u16,
    work_dir: std::path::PathBuf,
}

impl Drop for SingleNodeProbeProxy {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let work_dir = self.work_dir.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let _ = tokio::fs::remove_dir_all(&work_dir).await;
        });
    }
}

pub async fn spawn_single_node_probe_proxy(node: &Node) -> Result<SingleNodeProbeProxy> {
    spawn_single_node_probe_proxy_with_chain(node, None).await
}

pub async fn spawn_single_node_probe_proxy_with_chain(
    node: &Node,
    chain_entry: Option<&Node>,
) -> Result<SingleNodeProbeProxy> {
    let mihomo = find_mihomo_executable().ok_or_else(|| anyhow!("未找到 Mihomo 内核"))?;
    let clash_proxies = nodes_to_clash_proxies(std::slice::from_ref(node));
    let mut clash_proxy = clash_proxies
        .into_iter()
        .next()
        .ok_or_else(|| anyhow!("节点无法转换为 Mihomo 配置: {}", node.protocol))?;

    let proxy_name = "speedtest-target".to_string();
    if let Some(map) = clash_proxy.as_object_mut() {
        map.insert("name".into(), json!(proxy_name));
    }

    let mut proxies_list = Vec::with_capacity(2);
    if let Some(entry) = chain_entry.filter(|e| e.id != node.id) {
        let mut entry_clash = nodes_to_clash_proxies(std::slice::from_ref(entry))
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("链式前置节点无法转换为 Mihomo 配置: {}", entry.protocol))?;
        let entry_name = "speedtest-entry";
        if let Some(map) = entry_clash.as_object_mut() {
            map.insert("name".into(), json!(entry_name));
        }
        if let Some(map) = clash_proxy.as_object_mut() {
            map.insert("dialer-proxy".into(), json!(entry_name));
        }
        crate::proxy::compiler::mihomo::adjust_nested_tunnel_chain(&entry_clash, &mut clash_proxy);
        proxies_list.push(entry_clash);
    }
    proxies_list.push(clash_proxy);

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mixed_port = listener.local_addr()?.port();
    drop(listener);

    let ctrl_listener = TcpListener::bind("127.0.0.1:0").await?;
    let ctrl_port = ctrl_listener.local_addr()?.port();
    drop(ctrl_listener);

    let config = json!({
        "mixed-port": mixed_port,
        "external-controller": format!("127.0.0.1:{ctrl_port}"),
        "secret": "",
        "allow-lan": false,
        "ipv6": false,
        "mode": "rule",
        "log-level": "silent",
        "proxies": proxies_list,
        "proxy-groups": [{
            "name": "PROXY",
            "type": "select",
            "proxies": [proxy_name]
        }],
        "rules": ["MATCH,PROXY"]
    });

    let work_dir = std::env::temp_dir().join(format!("vproxy-st-{}", Uuid::new_v4()));
    tokio::fs::create_dir_all(&work_dir).await?;
    let config_path = work_dir.join("config.yaml");
    tokio::fs::write(&config_path, serde_yaml::to_string(&config)?).await?;

    let mut command = Command::new(mihomo);
    command
        .env_remove("HTTP_PROXY")
        .env_remove("http_proxy")
        .env_remove("HTTPS_PROXY")
        .env_remove("https_proxy")
        .env_remove("ALL_PROXY")
        .env_remove("all_proxy")
        .arg("-d")
        .arg(&work_dir)
        .arg("-f")
        .arg(&config_path)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn()?;

    // 等待端口就绪（最多 3 秒）
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], mixed_port));
    let mut ready = false;
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            let _ = tokio::fs::remove_dir_all(&work_dir).await;
            anyhow::bail!("临时测速内核异常退出: {status}");
        }
        if TcpStream::connect(addr).await.is_ok() {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    if !ready {
        let _ = child.kill().await;
        let _ = tokio::fs::remove_dir_all(&work_dir).await;
        anyhow::bail!("临时测速内核启动超时");
    }

    Ok(SingleNodeProbeProxy {
        child,
        mixed_port,
        work_dir,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use serde_json::json;

    fn node(protocol: &str, config: Value) -> Node {
        let now = Utc::now();
        Node {
            id: format!("{protocol}-id"),
            source_id: None,
            protocol: protocol.into(),
            name: "test".into(),
            server: config["server"].as_str().unwrap().into(),
            port: config["port"].as_u64().unwrap() as u16,
            raw: String::new(),
            config,
            country: None,
            latency_ms: None,
            latency_ok: None,
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: None,
            latency_tested_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn manual_probe_target_default_is_cloudflare() {
        assert_eq!(
            PROXY_CONNECTIVITY_TEST_URL,
            "http://cp.cloudflare.com/generate_204"
        );
    }

    #[test]
    fn build_mihomo_config_enables_unified_delay() {
        let proxies = vec![PreparedProxy {
            index: 0,
            id: "node-1".into(),
            name: "node-1".into(),
            config: json!({"name":"node-1","type":"http","server":"example.com","port":80}),
        }];
        let config = build_mihomo_config(&proxies, None, 19090);
        assert_eq!(config.get("unified-delay"), Some(&json!(true)));
    }

    #[tokio::test]
    async fn unified_delay_probe_resets_fallback_timer_and_uses_warm_rtt() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // 模拟主目标耗时 140ms 后返回 503，回退目标首包 100ms、复测暖包立即返回 204
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut fallback_hits = 0usize;
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 1024];
                loop {
                    let n = match stream.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.starts_with("GET /primary ") {
                        tokio::time::sleep(Duration::from_millis(140)).await;
                        let _ = stream
                            .write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                        break;
                    } else if req.starts_with("GET /fallback ") {
                        fallback_hits += 1;
                        if fallback_hits == 1 {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                        let _ = stream
                            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: keep-alive\r\n\r\n")
                            .await;
                        if fallback_hits >= 2 {
                            return;
                        }
                    } else {
                        break;
                    }
                }
            }
        });

        let client = reqwest::Client::builder()
            .no_proxy()
            .http1_only()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let primary = format!("http://{addr}/primary");
        let fallback = format!("http://{addr}/fallback");
        let (delay_ms, target) = probe_http_proxy_unified_delay_urls(&client, &primary, &fallback)
            .await
            .unwrap();
        let _ = server.await;

        assert_eq!(target, "Cloudflare");
        // 应反映回退目标第二次暖请求延迟（远小于 140ms 主目标失败耗时 + 100ms 首包耗时）
        assert!(
            delay_ms < 90,
            "expected warm unified RTT < 90ms, got {delay_ms}ms"
        );
    }

    #[tokio::test]
    async fn socks5_ip_warmup_completes_handshake_without_dns() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut hello = [0u8; 3];
            stream.read_exact(&mut hello).await.unwrap();
            assert_eq!(hello, [0x05, 0x01, 0x00]);
            stream.write_all(&[0x05, 0x00]).await.unwrap();
            let mut req = [0u8; 10];
            stream.read_exact(&mut req).await.unwrap();
            assert_eq!(&req[..4], &[0x05, 0x01, 0x00, 0x01]);
            assert_eq!(&req[4..8], &[1, 1, 1, 1]);
            assert_eq!(u16::from_be_bytes([req[8], req[9]]), 80);
            stream
                .write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await
                .unwrap();
        });

        assert!(socks5_dial_ip_warmup(port, [1, 1, 1, 1], 80, Duration::from_secs(2)).await);
        let _ = server.await;
    }

    #[test]
    fn prepares_supported_nodes_and_reports_unsupported_protocols() {
        let nodes = vec![
            node(
                "vless",
                json!({"server":"1.2.3.4","port":443,"uuid":"11111111-1111-1111-1111-111111111111","network":"ws","security":"tls"}),
            ),
            node(
                "anytls",
                json!({"server":"1.2.3.4","port":443,"password":"secret","sni":"example.com"}),
            ),
            node(
                "mieru",
                json!({"server":"1.2.3.4","port":443,"password":"secret"}),
            ),
        ];
        let (prepared, results) = prepare_proxies(&nodes);
        // mieru 现已受支持（vp-core / mihomo ≥1.18.7），三个节点均可进入探测
        assert_eq!(prepared.len(), 3);
        assert_eq!(prepared[0].id, "vless-id");
        assert!(results[0].is_none());
        assert!(results[1].is_none());
        assert!(results[2].is_none());
    }
    #[tokio::test]
    async fn isolates_invalid_proxy_without_rejecting_valid_batch_members() {
        let Some(mihomo) = find_mihomo_executable() else {
            return;
        };
        let work_dir = std::env::temp_dir().join(format!("vproxy-isolate-{}", Uuid::new_v4()));
        tokio::fs::create_dir_all(&work_dir).await.unwrap();
        let proxies = vec![
            PreparedProxy {
                index: 0,
                id: "valid".into(),
                name: "valid".into(),
                config: json!({"name":"valid","type":"http","server":"example.com","port":80}),
            },
            PreparedProxy {
                index: 1,
                id: "invalid".into(),
                name: "invalid".into(),
                config: json!({"name":"invalid","type":"not-a-real-protocol","server":"example.com","port":80}),
            },
        ];

        let (valid, rejected) = isolate_invalid_proxies(proxies, None, &mihomo, &work_dir)
            .await
            .unwrap();

        assert_eq!(valid.len(), 1);
        assert_eq!(valid[0].id, "valid");
        assert_eq!(rejected.len(), 1);
        assert_eq!(rejected[0].0.id, "invalid");
        assert!(!rejected[0].1.is_empty());
        let _ = tokio::fs::remove_dir_all(work_dir).await;
    }

    #[test]
    fn test_is_connection_failure_distinguishes_dead_nodes_from_http_blocks() {
        // 连接不可达/超时/断开：属于死节点，应当跳过回退目标探测
        assert!(is_connection_failure("operation timed out"));
        assert!(is_connection_failure("connection refused"));
        assert!(is_connection_failure("Google: HTTP 504 Gateway Timeout"));
        assert!(is_connection_failure("proxy connection closed"));
        assert!(is_connection_failure(
            "connectex: A connection attempt failed"
        ));
        assert!(is_connection_failure("os error 10060"));
        assert!(is_connection_failure("network is unreachable"));

        // HTTP 状态码拦截（如 Google 403 / 429 / 503 等）：说明隧道畅通但目标受阻，需走回退目标
        assert!(!is_connection_failure("Google: HTTP 403 Forbidden"));
        assert!(!is_connection_failure("Google: HTTP 429 Too Many Requests"));
        assert!(!is_connection_failure(
            "Google: HTTP 503 Service Unavailable"
        ));
    }

    #[tokio::test]
    async fn test_single_node_probe_proxy_lifecycle() {
        let Some(_mihomo) = find_mihomo_executable() else {
            return;
        };
        let node = node("http", json!({"server":"127.0.0.1","port":8080}));
        let runner = spawn_single_node_probe_proxy(&node).await;
        if let Ok(runner) = runner {
            assert!(runner.mixed_port > 0);
            let dir = runner.work_dir.clone();
            assert!(dir.exists());
            drop(runner);
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(!dir.exists());
        }
    }

    #[tokio::test]
    async fn test_verify_nodes_with_vpcore_mock() {
        let Some(vpcore) = crate::kernel::find_kernel_executable(crate::kernel::KernelKind::VpCore)
        else {
            return;
        };
        let dummy = node("http", json!({"server":"127.0.0.1","port":9999}));
        let network_limit = Arc::new(Semaphore::new(10));
        let results = verify_nodes_with_vpcore_path(
            vec![dummy],
            Duration::from_millis(500),
            &vpcore,
            None::<fn(ProxyProbeProgress)>,
            network_limit,
            false,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, "http-id");
        assert!(!results[0].ok);
    }

    #[test]
    fn chain_entry_wires_dialer_proxy_for_other_nodes_without_self_loop() {
        let mut entry = node(
            "ss",
            json!({"server":"1.1.1.1","port":8388,"password":"p","cipher":"aes-128-gcm"}),
        );
        entry.id = "entry-id".into();
        let mut target = node(
            "ss",
            json!({"server":"2.2.2.2","port":8388,"password":"p","cipher":"aes-128-gcm"}),
        );
        target.id = "exit-id".into();

        let (mut prepared, results) = prepare_proxies(&[entry.clone(), target.clone()]);
        assert!(results.iter().all(Option::is_none));
        let entry_cfg = prepare_chain_entry_and_wire(&entry, &mut prepared)
            .unwrap()
            .expect("should produce chain entry proxy");

        assert!(prepared[0].config.get("dialer-proxy").is_none());
        assert_eq!(
            prepared[1].config["dialer-proxy"].as_str(),
            Some(CHAIN_ENTRY_PROXY_NAME)
        );

        let built = build_mihomo_config(&prepared, Some(&entry_cfg), 9090);
        let proxies = built["proxies"].as_array().unwrap();
        assert_eq!(proxies.len(), 3);
        assert_eq!(proxies[2]["name"].as_str(), Some(CHAIN_ENTRY_PROXY_NAME));
        let group_proxies = built["proxy-groups"][0]["proxies"].as_array().unwrap();
        assert_eq!(group_proxies.len(), 2);
    }

    #[test]
    fn vpcore_probe_config_enables_ipv6_dns_and_cold_udp_timeout_floor() {
        let tcp = PreparedProxy {
            index: 0,
            id: "ss-1".into(),
            name: "ss-1".into(),
            config: json!({"name": "ss-1", "type": "ss", "server": "1.1.1.1", "port": 8388}),
        };
        let wg = PreparedProxy {
            index: 1,
            id: "wg-1".into(),
            name: "wg-1".into(),
            config: json!({"name": "wg-1", "type": "wireguard", "server": "148.59.165.6", "port": 20470, "ipv6": "2a11:6c7:f09:1e9::2/64", "ip-version": "ipv6"}),
        };

        assert_eq!(
            effective_vpcore_probe_timeout(
                Duration::from_millis(1500),
                std::slice::from_ref(&tcp),
                false
            ),
            Duration::from_millis(1500)
        );
        assert_eq!(
            effective_vpcore_probe_timeout(
                Duration::from_millis(1500),
                std::slice::from_ref(&wg),
                false
            ),
            Duration::from_millis(5000)
        );
        assert_eq!(
            effective_vpcore_probe_timeout(
                Duration::from_millis(8000),
                std::slice::from_ref(&wg),
                false
            ),
            Duration::from_millis(8000)
        );
        assert_eq!(
            effective_vpcore_probe_timeout(Duration::from_millis(1500), &[tcp], true),
            Duration::from_millis(5000)
        );

        let built = build_vpcore_probe_config(&[wg], None);
        assert_eq!(built["unified-delay"], json!(true));
        assert_eq!(built["dns"]["enable"], json!(true));
        assert_eq!(built["dns"]["ipv6"], json!(true));
        assert!(!built["dns"]["default-nameserver"]
            .as_array()
            .unwrap()
            .is_empty());
        assert!(!built["dns"]["proxy-server-nameserver"]
            .as_array()
            .unwrap()
            .is_empty());
        assert!(!built["dns"]["nameserver"].as_array().unwrap().is_empty());

        let cli_ms = vpcore_cli_timeout_ms(Duration::from_millis(2000));
        assert!(cli_ms >= 2857);
        assert_eq!(vpcore_cli_timeout_ms(Duration::from_millis(100)), 500);
        assert_eq!(vpcore_cli_timeout_ms(Duration::from_secs(60)), 30_000);
        assert!(vpcore_batch_budget(512, 5000) > Duration::from_secs(90));
        assert_eq!(vpcore_batch_budget(64, 2858), Duration::from_secs(60));
        assert_eq!(vpcore_batch_concurrency(1), 1);
        assert_eq!(vpcore_batch_concurrency(32), 1);
        assert_eq!(vpcore_batch_concurrency(33), 1);
        assert_eq!(vpcore_batch_concurrency(63), 1);
        assert_eq!(vpcore_batch_concurrency(64), 2);
        assert_eq!(vpcore_batch_concurrency(95), 2);
        assert_eq!(vpcore_batch_concurrency(96), 3);

        let parsed = parse_vpcore_test_stdout_json("{\"nodeA\": 42, \"nodeB\": null}").unwrap();
        assert_eq!(parsed.get("nodeA"), Some(&Some(42)));
        assert_eq!(parsed.get("nodeB"), Some(&None));
    }

    #[test]
    fn vpcore_chain_entry_sanitizes_before_wiring_and_excludes_entry_from_group() {
        let mut entry = node(
            "wireguard",
            json!({
                "server": "1.1.1.1",
                "port": 51820,
                "local-address": ["10.0.0.2/32"],
                "private-key": "priv1",
                "public-key": "pub1",
                "mtu": 1480
            }),
        );
        entry.id = "wg-entry".into();
        let exit = node(
            "wireguard",
            json!({
                "server": "2.2.2.2",
                "port": 51820,
                "ip": "10.0.0.2",
                "private-key": "priv2",
                "public-key": "pub2",
                "mtu": 1420
            }),
        );
        let (mut prepared, _) = prepare_proxies(&[exit]);
        for p in &mut prepared {
            if let Some(po) = p.config.as_object_mut() {
                crate::proxy::compiler::vp_core::sanitize_vpcore_proxy_in_place(po, false);
            }
        }
        let entry_cfg = prepare_vpcore_chain_entry_and_wire(&entry, &mut prepared)
            .unwrap()
            .expect("chain entry should be wired");
        assert!(entry_cfg["mtu"].as_u64().unwrap_or(0) <= 1420);
        let built = build_vpcore_probe_config(&prepared, Some(&entry_cfg));
        let group_members = built["proxy-groups"][0]["proxies"].as_array().unwrap();
        assert_eq!(group_members.len(), 1);
        assert!(built["proxies"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == CHAIN_ENTRY_PROXY_NAME));
    }
}
