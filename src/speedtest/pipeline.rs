use crate::db::Database;
use crate::kernel::{
    find_kernel_executable, select_proxy_kernel, select_proxy_kernel_preference_for_node,
    select_proxy_kernel_preference_for_node_with, KernelKind, KernelPreference,
};
use crate::models::{LatencyResult, Node, SpeedTestSummary, GOOGLE_PROXY_TEST_KIND};
use crate::proxy::verify_nodes_with_kernel_progress_with_chain;
use crate::proxy_probe::{ProxyProbeProgress, ProxyProbeResult};
use crate::speedtest::dns::resolve_targets_parallel;
use crate::speedtest::prefilter::probe_full_resolved;
use crate::speedtest::{SpeedTestOptions, SpeedTestPhase, SpeedTestProgress, SpeedtestIntensity};
use anyhow::Result;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tracing::info;

/// 精准生成节点出口聚类指纹。
/// 仅当 IP、端口、协议、SNI/Host 伪装域名、路径（WS/gRPC）和节点凭证（UUID/密码）全部一致时，
/// 才认定为真正相同物理落地的镜像节点，杜绝 CDN Anycast / 共享中转 IP 的误聚类。
pub fn node_physical_egress_key(node: &Node, resolved_ip: Option<std::net::IpAddr>) -> String {
    let endpoint = if let Some(ip) = resolved_ip {
        format!("{}:{}", ip, node.port)
    } else {
        format!("{}:{}", node.server.trim().to_ascii_lowercase(), node.port)
    };
    let protocol = node.protocol.trim().to_ascii_lowercase();
    let host_or_sni = node
        .config
        .get("sni")
        .or_else(|| node.config.get("server_name"))
        .or_else(|| node.config.get("host"))
        .or_else(|| {
            node.config
                .get("ws-opts")
                .and_then(|w| w.get("headers"))
                .and_then(|h| h.get("Host"))
        })
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let path = node
        .config
        .get("path")
        .or_else(|| node.config.get("ws-opts").and_then(|w| w.get("path")))
        .or_else(|| {
            node.config
                .get("grpc-opts")
                .and_then(|g| g.get("grpc-service-name"))
        })
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let fingerprint = crate::parser::node_fingerprint(node);
    format!("{endpoint}|{protocol}|{host_or_sni}|{path}|{fingerprint}")
}

/// 二阶段淘汰里"谁有资格进真实握手"的判据。
///
/// 1. TCP 通了就进。
/// 2. 私网 / 端口 0 / 非法主机名直接淘汰 —— 内核拿着它也一样连不上，没必要花一次握手。
/// 3. 公网主机名：只有"我们这一侧压根没解出地址"才交给内核（内核有 DoH / 经代理那条解析路，
///    不能替它判死）；解出了地址却连不上 ⇒ 淘汰，由调用方按 `tcp_prefilter` 落库标成不可用。
/// 4. DNS 污染容错：若本地 DNS 返回了疑似被污染的保留/虚假 IP（Bogon 等），放行交由内核 DoH 救活。
pub fn reaches_proxy_stage(
    result: &LatencyResult,
    dns: Option<&Result<Vec<SocketAddr>, String>>,
) -> bool {
    if result.ok {
        return true;
    }
    if result.port == 0 || !crate::hostutil::is_public_proxy_host(&result.server) {
        return false;
    }
    match dns {
        None => true,
        Some(Err(_)) => true,
        Some(Ok(addresses)) => {
            if addresses.is_empty() {
                return true;
            }
            // 若为域名，且解析出的地址疑似包含被投毒/保留地址，放行交由内核 DoH 尝试解析
            let is_domain = result.server.parse::<std::net::IpAddr>().is_err();
            is_domain
                && addresses
                    .iter()
                    .any(|sa| crate::speedtest::dns::is_suspected_polluted_ip(&sa.ip()))
        }
    }
}

pub fn requires_proxy_without_tcp(protocol: &str) -> bool {
    matches!(
        protocol.to_ascii_lowercase().as_str(),
        "hysteria" | "hysteria2" | "hy2" | "tuic" | "wireguard" | "wg" | "masque"
    )
}

pub async fn run_speedtest_pipeline(
    db: &Database,
    nodes: Vec<Node>,
    opts: SpeedTestOptions,
    progress: Option<impl Fn(SpeedTestProgress) + Send + Sync>,
    network_limit: Arc<Semaphore>,
    cancelled: Arc<AtomicBool>,
) -> Result<SpeedTestSummary> {
    if cancelled.load(Ordering::Relaxed) {
        anyhow::bail!("测速任务已取消");
    }
    let chain_entry_node: Option<Node> = if let Some(ref entry_id) = opts.chain_entry_node_id {
        match db.get_node(entry_id).await? {
            Some(entry) => {
                info!(
                    entry_id = %entry.id,
                    entry_name = %entry.name,
                    "链式测速已启用：待测节点将经前置中继出站探测"
                );
                Some(entry)
            }
            None => {
                tracing::warn!(
                    entry_id = %entry_id,
                    "链式测速前置节点不存在于数据库，本轮回退直连测速"
                );
                None
            }
        }
    } else {
        None
    };

    // 「沿用已验证结果」：直连模式下 N 分钟内真验证过的节点不重复进本轮；
    // 链式测速模式下路径经过前置中继（与直连不可混用），强制重测以匹配实时链式体验。
    let nodes = if opts.reuse_verified_minutes > 0 && chain_entry_node.is_none() {
        let cutoff =
            chrono::Utc::now() - chrono::Duration::minutes(opts.reuse_verified_minutes as i64);
        let (pending, reused): (Vec<Node>, Vec<Node>) = nodes.into_iter().partition(|node| {
            !(node.latency_ok.is_some() && node.latency_tested_at.is_some_and(|at| at >= cutoff))
        });
        if !reused.is_empty() {
            info!(reused = reused.len(), "沿用近期已验证的节点结果，跳过重测");
        }
        pending
    } else {
        nodes
    };
    let total = nodes.len();
    let mut proxy_nodes: HashMap<String, Node> = nodes
        .iter()
        .cloned()
        .map(|node| (node.id.clone(), node))
        .collect();
    let concurrency = opts.concurrency.clamp(1, 512) as usize;
    let (prefilter_timeout_ms, proxy_timeout_duration) = match opts.intensity {
        SpeedtestIntensity::Fast => (
            (opts.timeout_ms * 2 / 3).clamp(1000, 2200),
            Duration::from_millis(opts.timeout_ms.clamp(800, 3000) as u64),
        ),
        // 用户设置的超时时间（例如 5000ms）在标准模式下真实生效，不再被硬编码截断；
        // TCP 预筛超时至少留出一次 Windows SYN 重传（InitialRTO=1000ms）+ 跨境握手 RTT，
        // 避免高抖动 TLS/AnyTLS 节点在预筛阶段被 `timeout/3` 过早误杀。
        SpeedtestIntensity::Standard => (
            (opts.timeout_ms * 2 / 3).clamp(2000, 4000),
            Duration::from_millis(opts.timeout_ms.clamp(1000, 15000) as u64),
        ),
        SpeedtestIntensity::Deep => (
            opts.timeout_ms.clamp(2500, 6000),
            Duration::from_millis(opts.timeout_ms.clamp(1500, 15000) as u64),
        ),
    };

    info!(
        total,
        concurrency,
        intensity = ?opts.intensity,
        timeout_ms = opts.timeout_ms,
        download = opts.measure_download,
        tcp_ping_only = opts.tcp_ping_only,
        "starting speedtest pipeline"
    );

    let started = Instant::now();

    // 1. 并发 DNS 预解析
    let dns_targets: Vec<(String, u16)> =
        nodes.iter().map(|n| (n.server.clone(), n.port)).collect();
    // DNS 阶段走独立 DnsResolve 阶段上报，避免与后续 TCP 预筛的节点总数混淆
    let resolved = {
        let progress = progress.as_ref();
        resolve_targets_parallel(
            dns_targets,
            network_limit.clone(),
            Duration::from_millis(3500),
            progress.map(|cb| {
                move |done: usize, total: usize| {
                    cb(SpeedTestProgress {
                        phase: SpeedTestPhase::DnsResolve,
                        done,
                        total,
                        ok: 0,
                        fail: 0,
                        elapsed: started.elapsed(),
                        kernel: None,
                        batch_index: None,
                        batch_total: None,
                    })
                }
            }),
        )
        .await
    };

    // 2. TCP 粗筛探测：固定 worker 池逐个从队列取节点——无论节点多少，在途任务恒 ≤
    //    concurrency。旧实现先为全量节点 spawn task、再在 task 内等信号量，大节点库下
    //    等待 task 及其携带的节点副本会随节点数线性膨胀。
    let (job_tx, job_rx) =
        tokio::sync::mpsc::unbounded_channel::<(Node, Result<Vec<std::net::SocketAddr>, String>)>();
    let (result_tx, mut result_rx) =
        tokio::sync::mpsc::channel::<LatencyResult>(concurrency.max(4));
    let mut tasks = JoinSet::new();
    let job_rx = Arc::new(tokio::sync::Mutex::new(job_rx));
    for _ in 0..concurrency {
        let job_rx = job_rx.clone();
        let network_limit = network_limit.clone();
        let result_tx = result_tx.clone();
        let chain_entry_id = chain_entry_node.as_ref().map(|e| e.id.clone());
        let skip_direct_prefilter_for_chain = chain_entry_id.is_some() && !opts.tcp_ping_only;
        tasks.spawn(async move {
            loop {
                let Some((node, addresses)) = job_rx.lock().await.recv().await else {
                    break;
                };
                let result = {
                    let network_limit = network_limit.clone();
                    let chain_entry_id = chain_entry_id.clone();
                    async {
                        let _net_permit = match network_limit.acquire_owned().await {
                            Ok(permit) => permit,
                            Err(_) => {
                                return LatencyResult {
                                    id: node.id,
                                    name: node.name,
                                    server: node.server,
                                    port: node.port,
                                    ok: false,
                                    latency_ms: None,
                                    download_kbps: None,
                                    latency_kernel: None,
                                    latency_test_kind: Some("concurrency_limit".into()),
                                    message: "测速并发控制已关闭".into(),
                                };
                            }
                        };

                        if skip_direct_prefilter_for_chain
                            && chain_entry_id.as_deref() != Some(node.id.as_str())
                            && node.port > 0
                            && crate::hostutil::is_public_proxy_host(&node.server)
                        {
                            return LatencyResult {
                                id: node.id,
                                name: node.name,
                                server: node.server,
                                port: node.port,
                                ok: true,
                                latency_ms: None,
                                download_kbps: None,
                                latency_kernel: None,
                                latency_test_kind: None,
                                message: "链式测速跳过直连预筛，经前置中继握手".into(),
                            };
                        }

                        if requires_proxy_without_tcp(&node.protocol) {
                            let can_resolve =
                                addresses.as_ref().map(|a| !a.is_empty()).unwrap_or(false);
                            let message = if can_resolve {
                                "UDP/QUIC 协议跳过 TCP 预筛，直进内核握手".to_string()
                            } else {
                                format!("DNS 解析失败: {:?}", addresses.err().unwrap_or_default())
                            };
                            return LatencyResult {
                                id: node.id,
                                name: node.name,
                                server: node.server,
                                port: node.port,
                                ok: can_resolve,
                                latency_ms: None,
                                download_kbps: None,
                                latency_kernel: None,
                                latency_test_kind: (!can_resolve).then(|| "dns_fail".into()),
                                message,
                            };
                        }

                        let (ok, latency_ms, download_kbps, message) = probe_full_resolved(
                            &node.server,
                            node.port,
                            prefilter_timeout_ms,
                            addresses,
                        )
                        .await;

                        LatencyResult {
                            id: node.id,
                            name: node.name,
                            server: node.server,
                            port: node.port,
                            ok,
                            latency_ms,
                            download_kbps,
                            latency_kernel: None,
                            latency_test_kind: (!ok).then(|| "tcp_prefilter".into()),
                            message,
                        }
                    }
                    .await
                };
                if result_tx.send(result).await.is_err() {
                    break;
                }
            }
        });
    }
    // 队列填充端有界背压：节点留在 Vec 里逐个入队，不再一次性克隆进每个 task
    for node in nodes {
        let addresses = match resolved.get(&(node.server.clone(), node.port)) {
            Some(res) => res.clone(),
            None => Err("DNS 解析未覆盖".into()),
        };
        if job_tx.send((node, addresses)).is_err() {
            break;
        }
    }
    drop(job_tx);
    // 释放原始 sender：主循环靠 recv() 返回 None 收尾，任何一个 result_tx 克隆
    // 残留都会让收集循环在收完全部结果后永久挂起
    drop(result_tx);

    let mut results = Vec::with_capacity(total);
    let mut done = 0;
    let mut ok_count = 0;
    while let Some(result) = result_rx.recv().await {
        if cancelled.load(Ordering::Relaxed) {
            tasks.abort_all();
            info!("TCP 预筛阶段收到中断信号，提前终止余下预筛任务");
            break;
        }
        done += 1;
        if result.ok {
            ok_count += 1;
        }
        if let Some(progress_cb) = progress.as_ref() {
            progress_cb(SpeedTestProgress {
                phase: SpeedTestPhase::TcpPrefilter,
                done,
                total,
                ok: ok_count,
                fail: done.saturating_sub(ok_count),
                elapsed: started.elapsed(),
                kernel: None,
                batch_index: None,
                batch_total: None,
            });
        }
        results.push(result);
    }

    if cancelled.load(Ordering::Relaxed) {
        info!("测速任务已收到中断请求，提前退出");
        let ok = results.iter().filter(|r| r.ok).count();
        let fail = results.len() - ok;
        return Ok(SpeedTestSummary {
            total: results.len(),
            ok,
            fail,
            avg_ms: None,
            avg_download_kbps: None,
            results,
        });
    }

    // === 双模测速分支：如果开启了 tcp_ping_only，直接完成并落库，跳过所有内核握手 ===
    if opts.tcp_ping_only {
        info!("【快速 TCP Ping 模式】生效：直接写入 TCP 延迟，跳过真实内核代理握手");
        let updates: Vec<_> = results
            .iter()
            .map(|r| {
                (
                    r.id.clone(),
                    r.ok,
                    r.latency_ms,
                    r.download_kbps,
                    None,
                    Some("tcp_ping".to_string()),
                )
            })
            .collect();

        for chunk in updates.chunks(500) {
            db.update_node_speeds_batch(chunk).await?;
        }

        results.sort_by(|a, b| match (a.ok, b.ok) {
            (true, true) => match (a.latency_ms, b.latency_ms) {
                (Some(am), Some(bm)) => am.cmp(&bm),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => a.name.cmp(&b.name),
            },
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            (false, false) => a.name.cmp(&b.name),
        });

        let ok = results.iter().filter(|r| r.ok).count();
        let fail = results.len() - ok;
        let latencies: Vec<_> = results.iter().filter_map(|r| r.latency_ms).collect();
        let downloads: Vec<_> = results.iter().filter_map(|r| r.download_kbps).collect();

        return Ok(SpeedTestSummary {
            total: results.len(),
            ok,
            fail,
            avg_ms: (!latencies.is_empty())
                .then(|| latencies.iter().sum::<i64>() as f64 / latencies.len() as f64),
            avg_download_kbps: (!downloads.is_empty())
                .then(|| downloads.iter().sum::<f64>() / downloads.len() as f64),
            results,
        });
    }

    // 3. 完整真实代理握手阶段
    //
    // 二阶段淘汰（用户 2026-10-22 定）：**TCP 预筛没过的节点不再进真实握手**。
    // 以前的条件是 `result.ok || is_public_proxy_host(server)`，而 `is_public_proxy_host`
    // 只排除 localhost/私网/保留地址 ⇒ 所有公网域名一律进握手（他那一库 16,066 个节点里
    // 15,329 个的 `latency_test_kind` 是 google_proxy，就是这句话的结果）：预筛白跑一轮，
    // 还在进度条上报出一个"成功 10000"这种谁都不该当成"可用"的数字。
    // 保留一个例外：DNS 在我们这一侧根本没解出来的 —— 内核有自己那条解析路（DoH / 经代理），
    // 不该替内核判死。UDP/QUIC 协议在上面已按"能解析就放行"处理，不经过 TCP 判定。
    let proxy_candidates: Vec<Node> = results
        .iter()
        .filter(|result| {
            reaches_proxy_stage(result, resolved.get(&(result.server.clone(), result.port)))
        })
        .filter_map(|result| proxy_nodes.remove(&result.id))
        .collect();

    let prefilter_failures: Vec<_> = results
        .iter()
        .filter(|result| !result.ok && !proxy_candidates.iter().any(|c| c.id == result.id))
        .map(|result| {
            (
                result.id.clone(),
                false,
                result.latency_ms,
                None,
                None,
                Some("tcp_prefilter".to_string()),
            )
        })
        .collect();
    for chunk in prefilter_failures.chunks(500) {
        db.update_node_speeds_batch(chunk).await?;
    }

    if cancelled.load(Ordering::Relaxed) {
        info!("测速任务已收到中断请求，跳过真实代理握手");
        let ok = results.iter().filter(|r| r.ok).count();
        let fail = results.len() - ok;
        return Ok(SpeedTestSummary {
            total: results.len(),
            ok,
            fail,
            avg_ms: None,
            avg_download_kbps: None,
            results,
        });
    }

    info!(
        candidates = proxy_candidates.len(),
        "starting real proxy verification"
    );

    let proxy_timeout = proxy_timeout_duration;
    let proxy_batch_size = if opts.persistent_kernel {
        crate::proxy_probe::PERSISTENT_MIHOMO_BATCH_SIZE
    } else {
        256
    };
    let conditional_isolation = opts.conditional_isolation;
    let proxy_total = proxy_candidates.len();

    // 同物理落地节点剪枝
    let (actual_candidates, physical_mirrors) = if opts.dedup_egress {
        let mut groups: std::collections::HashMap<String, Vec<Node>> =
            std::collections::HashMap::new();
        for node in proxy_candidates {
            let resolved_ip = resolved
                .get(&(node.server.clone(), node.port))
                .and_then(|res| res.as_ref().ok())
                .and_then(|addrs| addrs.first().map(|a| a.ip()));
            let physical_key = node_physical_egress_key(&node, resolved_ip);
            groups.entry(physical_key).or_default().push(node);
        }

        let mut representatives = Vec::with_capacity(groups.len());
        let mut mirrors: std::collections::HashMap<String, Vec<Node>> =
            std::collections::HashMap::new();
        for (_key, mut group) in groups {
            let rep = group.remove(0);
            if !group.is_empty() {
                mirrors.insert(rep.id.clone(), group);
            }
            representatives.push(rep);
        }
        info!(
            representatives = representatives.len(),
            mirrors = mirrors.values().map(|v| v.len()).sum::<usize>(),
            "同物理落地剪枝生效：过滤镜像重复握手"
        );
        (representatives, mirrors)
    } else {
        (proxy_candidates, std::collections::HashMap::new())
    };

    let mut mihomo_nodes = Vec::new();
    let mut sing_box_nodes = Vec::new();
    let mut xray_nodes = Vec::new();
    let mut meow_nodes = Vec::new();
    let mut vpcore_nodes = Vec::new();
    let mut proxy_results = Vec::new();
    let mut result_kernels = HashMap::new();

    for node in actual_candidates {
        let selected_kernel = select_speedtest_kernel_for_node(
            &node,
            opts.kernel_preference,
            chain_entry_node.as_ref(),
        );
        match selected_kernel {
            Ok(KernelKind::Mihomo) => {
                result_kernels.insert(node.id.clone(), KernelKind::Mihomo);
                mihomo_nodes.push(node);
            }
            Ok(KernelKind::SingBox) => {
                result_kernels.insert(node.id.clone(), KernelKind::SingBox);
                sing_box_nodes.push(node);
            }
            Ok(KernelKind::Xray) => {
                result_kernels.insert(node.id.clone(), KernelKind::Xray);
                xray_nodes.push(node);
            }
            Ok(KernelKind::Meow) => {
                result_kernels.insert(node.id.clone(), KernelKind::Meow);
                meow_nodes.push(node);
            }
            Ok(KernelKind::VpCore) => {
                result_kernels.insert(node.id.clone(), KernelKind::VpCore);
                vpcore_nodes.push(node);
            }
            Err(error) => proxy_results.push(ProxyProbeResult {
                id: node.id,
                ok: false,
                latency_ms: None,
                message: format!("kernel select error: {error}"),
            }),
        }
    }

    let rejected_done = proxy_results.len();
    let rejected_ok = 0;

    if opts.parallel_kernels {
        let mut kernel_tasks = JoinSet::new();
        let speedtest_url = opts.speedtest_url.clone();
        let buckets = [
            (KernelKind::Mihomo, mihomo_nodes),
            (KernelKind::SingBox, sing_box_nodes),
            (KernelKind::Xray, xray_nodes),
            (KernelKind::Meow, meow_nodes),
            (KernelKind::VpCore, vpcore_nodes),
        ];
        for (kernel_kind, bucket_nodes) in buckets {
            if bucket_nodes.is_empty() {
                continue;
            }
            let limit = network_limit.clone();
            let test_url = speedtest_url.clone();
            let chain_entry = chain_entry_node.clone();
            kernel_tasks.spawn(async move {
                verify_nodes_with_kernel_progress_with_chain(
                    kernel_kind,
                    bucket_nodes,
                    proxy_timeout,
                    None,
                    limit,
                    proxy_batch_size,
                    conditional_isolation,
                    test_url,
                    chain_entry,
                )
                .await
            });
        }
        while let Some(res) = kernel_tasks.join_next().await {
            if cancelled.load(Ordering::Relaxed) {
                kernel_tasks.abort_all();
                info!("多内核并发握手收到中断请求，提前退出");
                break;
            }
            match res {
                Ok(Ok(items)) => proxy_results.extend(items),
                Ok(Err(e)) => tracing::error!("parallel kernel verification failed: {e}"),
                Err(e) => tracing::error!("parallel kernel task panicked: {e}"),
            }
        }
    } else {
        let mut buckets = [
            (KernelKind::Mihomo, mihomo_nodes),
            (KernelKind::SingBox, sing_box_nodes),
            (KernelKind::Xray, xray_nodes),
            (KernelKind::Meow, meow_nodes),
            (KernelKind::VpCore, vpcore_nodes),
        ];
        let order = ordered_sequential_kernels(opts.kernel_preference);
        let mut done_so_far = rejected_done;
        let mut ok_so_far = rejected_ok;
        for kernel in order {
            if cancelled.load(Ordering::Relaxed) {
                break;
            }
            let Some((_, bucket)) = buckets.iter_mut().find(|(k, _)| *k == kernel) else {
                continue;
            };
            let nodes = std::mem::take(bucket);
            if nodes.is_empty() {
                continue;
            }
            let batch_results = run_sequential_kernel(
                kernel,
                nodes,
                proxy_timeout,
                network_limit.clone(),
                proxy_batch_size,
                conditional_isolation,
                progress.as_ref(),
                done_so_far,
                ok_so_far,
                proxy_total,
                started,
                opts.speedtest_url.clone(),
                chain_entry_node.clone(),
            )
            .await?;
            done_so_far += batch_results.len();
            ok_so_far += batch_results.iter().filter(|r| r.ok).count();
            proxy_results.extend(batch_results);
        }
    }

    if let Some(progress) = progress.as_ref() {
        let ok = proxy_results.iter().filter(|result| result.ok).count();
        progress(SpeedTestProgress {
            phase: SpeedTestPhase::RealProxy,
            done: proxy_results.len(),
            total: proxy_total,
            ok,
            fail: proxy_results.len().saturating_sub(ok),
            elapsed: started.elapsed(),
            kernel: None,
            batch_index: None,
            batch_total: None,
        });
    }

    // 复用同物理落地的测速结果给镜像节点
    for (rep_id, mirror_nodes) in &physical_mirrors {
        if let Some(rep_res) = proxy_results.iter().find(|r| r.id == *rep_id).cloned() {
            for mirror in mirror_nodes {
                proxy_results.push(ProxyProbeResult {
                    id: mirror.id.clone(),
                    ok: rep_res.ok,
                    latency_ms: rep_res.latency_ms,
                    message: format!("{} (同落地复用)", rep_res.message),
                });
                if let Some(k) = result_kernels.get(rep_id) {
                    result_kernels.insert(mirror.id.clone(), *k);
                }
            }
        }
    }

    let mut proxy_results_map: HashMap<String, ProxyProbeResult> = proxy_results
        .into_iter()
        .map(|result| (result.id.clone(), result))
        .collect();

    for result in &mut results {
        if let Some(proxy) = proxy_results_map.remove(&result.id) {
            result.ok = proxy.ok;
            result.latency_ms = proxy.latency_ms;
            // 批量测速管线仅测量延迟，下载吞吐专属于单节点实测；绝不根据延迟公式合成虚假带宽
            result.download_kbps = None;
            if let Some(kernel) = result_kernels.get(&result.id) {
                result.latency_kernel = Some(kernel.as_str().into());
                result.latency_test_kind = Some(GOOGLE_PROXY_TEST_KIND.into());
            }
            result.message = proxy.message;
        }
    }

    let updates: Vec<_> = results
        .iter()
        .map(|result| {
            (
                result.id.clone(),
                result.ok,
                result.latency_ms,
                result.download_kbps,
                result.latency_kernel.clone(),
                result.latency_test_kind.clone(),
            )
        })
        .collect();

    for chunk in updates.chunks(500) {
        db.update_node_speeds_batch(chunk).await?;
    }

    let ok = results.iter().filter(|result| result.ok).count();
    let fail = results.len() - ok;
    let avg_ms = {
        let vals: Vec<f64> = results
            .iter()
            .filter_map(|r| r.latency_ms.map(|v| v as f64))
            .collect();
        if vals.is_empty() {
            None
        } else {
            Some(vals.iter().sum::<f64>() / vals.len() as f64)
        }
    };
    let avg_download_kbps = {
        let vals: Vec<f64> = results.iter().filter_map(|r| r.download_kbps).collect();
        if vals.is_empty() {
            None
        } else {
            Some(vals.iter().sum::<f64>() / vals.len() as f64)
        }
    };

    results.sort_by(|a, b| match (a.ok, b.ok) {
        (true, true) => match (a.latency_ms, b.latency_ms) {
            (Some(am), Some(bm)) => am.cmp(&bm),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.name.cmp(&b.name),
        },
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        (false, false) => a.name.cmp(&b.name),
    });

    info!(
        ok,
        fail,
        ?avg_ms,
        ?avg_download_kbps,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "speedtest pipeline finished"
    );

    Ok(SpeedTestSummary {
        total: results.len(),
        ok,
        fail,
        avg_ms,
        avg_download_kbps,
        results,
    })
}

/// 为测速节点选择最合适的执行内核；开启链式测速且目标非前置节点本身时，
/// 确保选中的内核同时支持链式中继（Mihomo / VP-Core / Meow）以及前置与目标双端协议。
fn select_speedtest_kernel_for_node(
    node: &Node,
    pref: KernelPreference,
    chain_entry: Option<&Node>,
) -> Result<KernelKind> {
    if let Some(entry) = chain_entry.filter(|e| e.id != node.id) {
        let entry_supported_by = |k: KernelKind| {
            let Some(entry_pref) = (match k {
                KernelKind::Mihomo => Some(KernelPreference::Mihomo),
                KernelKind::Meow => Some(KernelPreference::Meow),
                KernelKind::VpCore => Some(KernelPreference::VpCore),
                _ => None,
            }) else {
                return false;
            };
            find_kernel_executable(k).is_some()
                && select_proxy_kernel_preference_for_node_with(
                    entry,
                    entry_pref,
                    false,
                    false,
                    |c| c == k,
                )
                .is_ok_and(|(chosen, _)| chosen == k)
        };
        if let Ok((k, _)) = select_proxy_kernel_preference_for_node_with(
            node,
            pref,
            false,
            false,
            entry_supported_by,
        ) {
            if k.supports_chain_proxy() {
                return Ok(k);
            }
        }
        if let Ok((k, _)) = select_proxy_kernel_preference_for_node_with(
            node,
            KernelPreference::Auto,
            false,
            false,
            entry_supported_by,
        ) {
            if k.supports_chain_proxy() {
                return Ok(k);
            }
        }
        return Err(anyhow::anyhow!(
            "当前未找到同时支持链式前置与目标节点（{}）的已安装内核（需要 Mihomo / VP-Core / Meow）",
            node.protocol
        ));
    }
    select_proxy_kernel_preference_for_node(node, pref, true, false)
        .map(|(k, _)| k)
        .or_else(|_| select_proxy_kernel(&node.protocol))
}

/// 按测速内核偏好排定串行执行顺序：若用户明确指定了测速内核，将其置于首位先测，回退内核后置。
fn ordered_sequential_kernels(preference: KernelPreference) -> [KernelKind; 5] {
    let mut order = [
        KernelKind::Mihomo,
        KernelKind::SingBox,
        KernelKind::Xray,
        KernelKind::Meow,
        KernelKind::VpCore,
    ];
    if let Some(preferred) = preference.kernel() {
        if let Some(pos) = order.iter().position(|&k| k == preferred) {
            order[..=pos].rotate_right(1);
        }
    }
    order
}

// 串行内核探测的流水线状态（批次游标、拒绝计数、起止时间）彼此独立推进，打包成结构体反而要为每个调用点手工搬运字段。
#[allow(clippy::too_many_arguments)]
async fn run_sequential_kernel<P>(
    kernel: KernelKind,
    nodes: Vec<Node>,
    proxy_timeout: Duration,
    network_limit: Arc<Semaphore>,
    proxy_batch_size: usize,
    conditional_isolation: bool,
    progress: Option<&P>,
    rejected_done: usize,
    rejected_ok: usize,
    proxy_total: usize,
    started: Instant,
    test_url: Option<String>,
    chain_entry: Option<Node>,
) -> Result<Vec<ProxyProbeResult>>
where
    P: Fn(SpeedTestProgress) + Send + Sync,
{
    if let Some(progress) = progress {
        let proxy_progress = |proxy: ProxyProbeProgress| {
            let done = rejected_done + proxy.done;
            let ok = rejected_ok + proxy.ok;
            progress(SpeedTestProgress {
                phase: SpeedTestPhase::RealProxy,
                done,
                total: proxy_total,
                ok,
                fail: done.saturating_sub(ok),
                elapsed: started.elapsed(),
                kernel: Some(kernel),
                batch_index: proxy.batch_index,
                batch_total: proxy.batch_total,
            });
        };
        verify_nodes_with_kernel_progress_with_chain(
            kernel,
            nodes,
            proxy_timeout,
            Some(&proxy_progress),
            network_limit,
            proxy_batch_size,
            conditional_isolation,
            test_url,
            chain_entry,
        )
        .await
    } else {
        verify_nodes_with_kernel_progress_with_chain(
            kernel,
            nodes,
            proxy_timeout,
            None,
            network_limit,
            proxy_batch_size,
            conditional_isolation,
            test_url,
            chain_entry,
        )
        .await
    }
}

#[cfg(test)]
mod two_stage_tests {
    use super::reaches_proxy_stage;
    use crate::models::LatencyResult;
    use std::net::SocketAddr;

    fn result(ok: bool) -> LatencyResult {
        LatencyResult {
            id: "n".into(),
            name: "n".into(),
            server: "cdn.example.com".into(),
            port: 443,
            ok,
            latency_ms: ok.then_some(30),
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: (!ok).then(|| "tcp_prefilter".into()),
            message: String::new(),
        }
    }

    fn resolved_to(list: &str) -> Result<Vec<SocketAddr>, String> {
        Ok(vec![list.parse::<SocketAddr>().expect("测试用的地址")])
    }

    /// 这条判据本身就是"二阶段淘汰"：TCP 没通 + 地址解得出来 ⇒ 不再进真实握手。
    /// 旧规则在这里放行的理由是"它是个公网主机"，而那条件排除的只有 localhost/私网 —— 等于全放行。
    #[test]
    fn tcp_failure_with_a_resolved_address_is_eliminated() {
        let dead = result(false);
        assert!(
            !reaches_proxy_stage(&dead, Some(&resolved_to("188.114.97.6:443"))),
            "解出了地址却连不上，应该淘汰"
        );
        assert!(reaches_proxy_stage(
            &result(true),
            Some(&resolved_to("188.114.97.6:443"))
        ));
    }

    /// 例外：DNS 在我们这一侧就没解出来 —— 内核有自己那条解析路（DoH / 经代理），不能替它判死。
    #[test]
    fn dns_side_failures_still_reach_the_kernel() {
        let dead = result(false);
        let no_record: Result<Vec<SocketAddr>, String> = Ok(vec![]);
        assert!(reaches_proxy_stage(&dead, None), "DNS 没覆盖到的交给内核");
        assert!(
            reaches_proxy_stage(&dead, Some(&Err("no records".into()))),
            "DNS 解析失败的交给内核"
        );
        assert!(
            reaches_proxy_stage(&dead, Some(&no_record)),
            "解出空列表（本地看不到记录）的交给内核"
        );
    }

    /// 私网 / 端口 0 直接淘汰 —— 内核拿着它也一样连不上。
    /// 这条是被 `persists_tcp_prefilter_failure_as_unavailable` 教出来的：那台 `127.0.0.1:80`
    /// 压根没进 DNS 表，只看"DNS 没解出来"就会把它错交给内核（第一版判据就在这儿翻的车）。
    #[test]
    fn private_hosts_never_reach_the_kernel() {
        let mut lan = result(false);
        lan.server = "127.0.0.1".into();
        assert!(
            !reaches_proxy_stage(&lan, None),
            "私网主机不该交给内核，该按 tcp_prefilter 落库"
        );
        let mut port_zero = result(false);
        port_zero.port = 0;
        assert!(
            !reaches_proxy_stage(&port_zero, None),
            "端口 0 不该交给内核"
        );
    }

    #[test]
    fn sequential_order_prioritizes_explicit_speedtest_kernel() {
        use super::ordered_sequential_kernels;
        use crate::kernel::{KernelKind, KernelPreference};

        assert_eq!(
            ordered_sequential_kernels(KernelPreference::Auto),
            [
                KernelKind::Mihomo,
                KernelKind::SingBox,
                KernelKind::Xray,
                KernelKind::Meow,
                KernelKind::VpCore,
            ]
        );
        assert_eq!(
            ordered_sequential_kernels(KernelPreference::VpCore)[0],
            KernelKind::VpCore
        );
        assert_eq!(
            ordered_sequential_kernels(KernelPreference::SingBox),
            [
                KernelKind::SingBox,
                KernelKind::Mihomo,
                KernelKind::Xray,
                KernelKind::Meow,
                KernelKind::VpCore,
            ]
        );
    }

    #[test]
    fn chain_speedtest_skips_non_chain_kernels_like_xray_and_singbox() {
        use super::select_speedtest_kernel_for_node;
        use crate::kernel::{find_kernel_executable, KernelKind, KernelPreference};
        use crate::models::Node;

        let chain_installed = [KernelKind::Mihomo, KernelKind::VpCore, KernelKind::Meow]
            .into_iter()
            .any(|k| find_kernel_executable(k).is_some());
        if !chain_installed {
            return;
        }

        let now = chrono::Utc::now();
        let entry = Node {
            id: "entry".into(),
            source_id: None,
            protocol: "ss".into(),
            name: "entry".into(),
            server: "1.1.1.1".into(),
            port: 8388,
            raw: String::new(),
            config: serde_json::json!({"type":"ss","server":"1.1.1.1","port":8388,"cipher":"aes-128-gcm","password":"p"}),
            country: None,
            latency_ms: None,
            latency_ok: None,
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: None,
            latency_tested_at: None,
            created_at: now,
            updated_at: now,
        };
        let mut target = entry.clone();
        target.id = "target".into();
        target.protocol = "vless".into();
        target.config = serde_json::json!({
            "type": "vless",
            "server": "2.2.2.2",
            "port": 443,
            "uuid": "11111111-1111-1111-1111-111111111111",
            "network": "tcp"
        });

        for pref in [
            KernelPreference::Auto,
            KernelPreference::Xray,
            KernelPreference::SingBox,
        ] {
            let chosen = select_speedtest_kernel_for_node(&target, pref, Some(&entry)).unwrap();
            assert!(
                chosen.supports_chain_proxy(),
                "链式测速必须选用支持链式的内核，但 {pref:?} 选中了 {chosen:?}"
            );
        }
    }
}
