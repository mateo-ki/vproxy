pub mod dns;
pub mod pipeline;
pub mod prefilter;

use crate::db::Database;
use crate::models::{LatencyResult, Node, SpeedTestSummary};
use crate::parser::node_fingerprint;
use crate::tasks::{TaskKind, TaskPhase, TaskTracker};
use anyhow::Result;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tracing::info;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SpeedtestIntensity {
    Fast,
    #[default]
    Standard,
    Deep,
}

impl SpeedtestIntensity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fast => "⚡ 极速模式 (轻度)",
            Self::Standard => "⚖️ 标准模式 (平衡)",
            Self::Deep => "🔬 深度模式 (严苛)",
        }
    }

    #[allow(dead_code)]
    pub fn description(self) -> &'static str {
        match self {
            Self::Fast => "并发 128，快速超时 1000ms，极速筛除大量离线僵尸节点",
            Self::Standard => "并发 64，标准超时 2000ms，稳定预筛 + 真实内核代理握手",
            Self::Deep => "并发 32，高容忍长超时 3500ms，低并发防丢包，严苛校验真实可用性",
        }
    }
}

/// TCP connect latency + optional download throughput probe.
#[derive(Clone)]
pub struct SpeedTester {
    db: Database,
    tasks: TaskTracker,
    manual_cancelled: Arc<AtomicBool>,
    active_cancels: Arc<std::sync::Mutex<Vec<Arc<AtomicBool>>>>,
}

pub struct ActiveCancelGuard {
    active_cancels: Arc<std::sync::Mutex<Vec<Arc<AtomicBool>>>>,
    token: Arc<AtomicBool>,
}

impl Drop for ActiveCancelGuard {
    fn drop(&mut self) {
        let mut guard = self
            .active_cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.retain(|entry| !Arc::ptr_eq(entry, &self.token));
    }
}

#[derive(Clone)]
pub struct SpeedTestOptions {
    pub concurrency: u32,
    pub timeout_ms: u32,
    #[allow(dead_code)]
    pub measure_download: bool,
    #[allow(dead_code)]
    pub download_test_ms: u32,
    pub intensity: SpeedtestIntensity,
    /// 以下选项对应「系统设置 → 测速优化」的开关
    pub parallel_kernels: bool,
    pub persistent_kernel: bool,
    pub reuse_verified_minutes: u32,
    pub conditional_isolation: bool,
    #[allow(dead_code)]
    pub download_top_n: u32,
    pub dedup_egress: bool,
    /// 快速 TCP Ping 模式：跳过内核代理真实握手，仅测试网络连通性
    pub tcp_ping_only: bool,
    /// 测速探测目标 URL（如 http://cp.cloudflare.com/generate_204）
    pub speedtest_url: Option<String>,
    /// 测速所偏好的内核（默认 Auto 自动按协议选最优内核）
    pub kernel_preference: crate::kernel::KernelPreference,
    /// 链式代理开启时，作为前置中继节点 ID（为 `Some` 且非目标节点本身时，测速流量经 `前置 ➔ 目标节点` 出站）
    pub chain_entry_node_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeedTestPhase {
    DnsResolve,
    TcpPrefilter,
    RealProxy,
}

#[derive(Debug, Clone, Copy)]
pub struct SpeedTestProgress {
    pub phase: SpeedTestPhase,
    pub done: usize,
    pub total: usize,
    pub ok: usize,
    pub fail: usize,
    pub elapsed: Duration,
    pub kernel: Option<crate::kernel::KernelKind>,
    pub batch_index: Option<usize>,
    pub batch_total: Option<usize>,
}

impl Default for SpeedTestOptions {
    fn default() -> Self {
        Self {
            concurrency: 64,
            timeout_ms: 2000,
            measure_download: false,
            download_test_ms: 800,
            intensity: SpeedtestIntensity::Standard,
            parallel_kernels: false,
            persistent_kernel: false,
            reuse_verified_minutes: 0,
            conditional_isolation: false,
            download_top_n: 0,
            dedup_egress: false,
            tcp_ping_only: false,
            speedtest_url: None,
            kernel_preference: crate::kernel::KernelPreference::VpCore,
            chain_entry_node_id: None,
        }
    }
}

impl SpeedTester {
    pub fn new(db: Database, tasks: TaskTracker) -> Self {
        Self {
            db,
            tasks,
            manual_cancelled: Arc::new(AtomicBool::new(false)),
            active_cancels: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    /// 派生一个完全独立取消域的 SpeedTester（供调度器 / HTTP API 与 GUI 各自隔离取消状态）。
    pub fn fork(&self) -> Self {
        Self::new(self.db.clone(), self.tasks.clone())
    }

    pub fn cancel(&self) {
        self.manual_cancelled.store(true, Ordering::Relaxed);
        let guard = self
            .active_cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for token in guard.iter() {
            token.store(true, Ordering::Relaxed);
        }
    }

    pub fn reset_cancel(&self) {
        // 仅清零空闲态的手动标记；绝不重置其他已在运行的任务 token。
        self.manual_cancelled.store(false, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        if self.manual_cancelled.load(Ordering::Relaxed) {
            return true;
        }
        let guard = self
            .active_cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.iter().any(|token| token.load(Ordering::Relaxed))
    }

    pub fn register_run_cancel(&self) -> (Arc<AtomicBool>, ActiveCancelGuard) {
        // 不在此处清零 manual_cancelled：避免在异步查库等待窗口期已按下的"停止测速"被吞掉；
        // 清零由调用方发起新测速前的 reset_cancel() 负责。
        let already_cancelled = self.manual_cancelled.load(Ordering::Relaxed);
        let token = Arc::new(AtomicBool::new(already_cancelled));
        {
            let mut guard = self
                .active_cancels
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.push(token.clone());
        }
        let drop_guard = ActiveCancelGuard {
            active_cancels: self.active_cancels.clone(),
            token: token.clone(),
        };
        (token, drop_guard)
    }

    pub async fn test_one(&self, node_id: &str, opts: SpeedTestOptions) -> Result<LatencyResult> {
        let mut summary = self.test_many(Some(vec![node_id.to_owned()]), opts).await?;
        summary
            .results
            .pop()
            .ok_or_else(|| anyhow::anyhow!("node not found"))
    }

    pub async fn test_many(
        &self,
        node_ids: Option<Vec<String>>,
        opts: SpeedTestOptions,
    ) -> Result<SpeedTestSummary> {
        self.test_many_with_progress(node_ids, opts, None::<fn(SpeedTestProgress)>)
            .await
    }

    pub async fn test_all_sources(&self, opts: SpeedTestOptions) -> Result<SpeedTestSummary> {
        self.test_all_sources_with_progress(opts, None::<fn(SpeedTestProgress)>)
            .await
    }

    pub async fn test_all_sources_with_progress(
        &self,
        opts: SpeedTestOptions,
        progress: Option<impl Fn(SpeedTestProgress) + Send + Sync>,
    ) -> Result<SpeedTestSummary> {
        self.test_all_sources_globally(opts, progress).await
    }

    async fn test_all_sources_globally(
        &self,
        opts: SpeedTestOptions,
        progress: Option<impl Fn(SpeedTestProgress) + Send + Sync>,
    ) -> Result<SpeedTestSummary> {
        let (run_cancel, _cancel_guard) = self.register_run_cancel();
        let groups = self.db.list_node_groups(None, None, None).await?;
        let source_keys: Vec<String> = groups
            .iter()
            .map(|group| {
                group
                    .source_id
                    .clone()
                    .unwrap_or_else(|| crate::db::UNGROUPED_SOURCE_ID.into())
            })
            .collect();
        let task_id = self.tasks.start(
            TaskKind::Speedtest,
            groups.iter().map(|group| {
                (
                    group
                        .source_id
                        .clone()
                        .unwrap_or_else(|| crate::db::UNGROUPED_SOURCE_ID.into()),
                    group.source_name.clone(),
                )
            }),
        );
        if run_cancel.load(Ordering::Relaxed) {
            for source_id in &source_keys {
                self.tasks.complete(&task_id, source_id, "测速已手动停止");
            }
            anyhow::bail!("测速已手动停止");
        }
        let all_nodes = self.db.list_nodes_for_speedtest().await?;
        if run_cancel.load(Ordering::Relaxed) {
            for source_id in &source_keys {
                self.tasks.complete(&task_id, source_id, "测速已手动停止");
            }
            anyhow::bail!("测速已手动停止");
        }
        if all_nodes.is_empty() {
            anyhow::bail!("没有可测速节点");
        }

        let mut copies: HashMap<String, Vec<Node>> = HashMap::new();
        let mut source_counts: HashMap<String, usize> = HashMap::new();
        for node in all_nodes {
            let source_key = node
                .source_id
                .clone()
                .unwrap_or_else(|| crate::db::UNGROUPED_SOURCE_ID.into());
            *source_counts.entry(source_key).or_default() += 1;
            copies
                .entry(node_fingerprint(&node))
                .or_default()
                .push(node);
        }
        for (source_id, count) in &source_counts {
            self.tasks.nodes(&task_id, source_id, *count);
            self.tasks
                .phase(&task_id, source_id, TaskPhase::TcpPrefilter);
        }

        let mut representatives = Vec::with_capacity(copies.len());
        let mut representative_fingerprints = HashMap::with_capacity(copies.len());
        for (fingerprint, nodes) in &copies {
            let representative = nodes[0].clone();
            representative_fingerprints.insert(representative.id.clone(), fingerprint.clone());
            representatives.push(representative);
        }
        info!(
            total_nodes = source_counts.values().sum::<usize>(),
            unique_nodes = representatives.len(),
            duplicates = source_counts.values().sum::<usize>() - representatives.len(),
            concurrency = opts.concurrency,
            "starting globally deduplicated speedtest"
        );

        let progress_tasks = self.tasks.clone();
        let progress_task_id = task_id.clone();
        let progress_sources = source_keys.clone();
        let progress_callback = progress.as_ref();
        let speedtest_started = Instant::now();
        let summary = self
            .run_speedtest_with_token(
                representatives,
                opts.clone(),
                Some(move |state: SpeedTestProgress| {
                    let phase = match state.phase {
                        SpeedTestPhase::DnsResolve | SpeedTestPhase::TcpPrefilter => {
                            TaskPhase::TcpPrefilter
                        }
                        SpeedTestPhase::RealProxy => TaskPhase::GoogleVerify,
                    };
                    if state.done.is_multiple_of(200) || state.done >= state.total {
                        for source_id in &progress_sources {
                            progress_tasks.phase(&progress_task_id, source_id, phase);
                        }
                    }
                    if let Some(progress) = progress_callback {
                        progress(state);
                    }
                }),
                Arc::new(Semaphore::new(opts.concurrency.clamp(1, 512) as usize)),
                run_cancel.clone(),
            )
            .await?;

        if run_cancel.load(Ordering::Relaxed) {
            for source_id in &source_keys {
                self.tasks.complete(&task_id, source_id, "测速已手动停止");
            }
            return Ok(summary);
        }

        let representative_results: HashMap<String, LatencyResult> = summary
            .results
            .into_iter()
            .map(|result| (result.id.clone(), result))
            .collect();
        let mut results = Vec::new();
        let mut source_stats: HashMap<String, (usize, usize)> = HashMap::new();
        let mut duplicate_updates = Vec::new();
        for (representative_id, fingerprint) in representative_fingerprints {
            let Some(result) = representative_results.get(&representative_id) else {
                continue;
            };
            for node in &copies[&fingerprint] {
                let source_id = node
                    .source_id
                    .clone()
                    .unwrap_or_else(|| crate::db::UNGROUPED_SOURCE_ID.into());
                let entry = source_stats.entry(source_id).or_default();
                if result.ok {
                    entry.0 += 1;
                } else {
                    entry.1 += 1;
                }
                let mut copy = result.clone();
                copy.id = node.id.clone();
                copy.name = node.name.clone();
                copy.server = node.server.clone();
                copy.port = node.port;
                if copy.id != representative_id {
                    duplicate_updates.push((
                        copy.id.clone(),
                        copy.ok,
                        copy.latency_ms,
                        copy.download_kbps,
                        copy.latency_kernel.clone(),
                        copy.latency_test_kind.clone(),
                    ));
                }
                results.push(copy);
            }
        }
        let update_started = Instant::now();
        for chunk in duplicate_updates.chunks(500) {
            self.db.update_node_speeds_batch(chunk).await?;
        }
        for source_id in &source_keys {
            self.tasks.phase(&task_id, source_id, TaskPhase::Updating);
            self.tasks.timings(
                &task_id,
                source_id,
                None,
                None,
                None,
                Some(speedtest_started.elapsed().as_millis() as u64),
                Some(update_started.elapsed().as_millis() as u64),
            );
            let (ok, fail) = source_stats.get(source_id).copied().unwrap_or_default();
            self.tasks.complete(
                &task_id,
                source_id,
                format!("测速完成：成功 {ok}，失败 {fail}"),
            );
        }
        build_speedtest_summary(results)
    }

    pub async fn test_many_with_progress(
        &self,
        node_ids: Option<Vec<String>>,
        opts: SpeedTestOptions,
        progress: Option<impl Fn(SpeedTestProgress) + Send + Sync>,
    ) -> Result<SpeedTestSummary> {
        let network_limit = Arc::new(Semaphore::new(opts.concurrency.clamp(1, 512) as usize));
        self.test_many_with_progress_limited(node_ids, opts, progress, network_limit)
            .await
    }

    async fn test_many_with_progress_limited(
        &self,
        node_ids: Option<Vec<String>>,
        opts: SpeedTestOptions,
        progress: Option<impl Fn(SpeedTestProgress) + Send + Sync>,
        network_limit: Arc<Semaphore>,
    ) -> Result<SpeedTestSummary> {
        let (run_cancel, _cancel_guard) = self.register_run_cancel();
        let nodes = if let Some(ids) = node_ids {
            self.db.get_nodes(&ids).await?
        } else {
            self.db.list_nodes_for_speedtest().await?
        };
        if run_cancel.load(Ordering::Relaxed) {
            anyhow::bail!("测速已手动停止");
        }
        self.run_speedtest_with_token(nodes, opts, progress, network_limit, run_cancel)
            .await
    }

    async fn run_speedtest_with_token(
        &self,
        nodes: Vec<Node>,
        opts: SpeedTestOptions,
        progress: Option<impl Fn(SpeedTestProgress) + Send + Sync>,
        network_limit: Arc<Semaphore>,
        run_cancel: Arc<AtomicBool>,
    ) -> Result<SpeedTestSummary> {
        pipeline::run_speedtest_pipeline(&self.db, nodes, opts, progress, network_limit, run_cancel)
            .await
    }
}

pub fn build_speedtest_summary(results: Vec<LatencyResult>) -> Result<SpeedTestSummary> {
    if results.is_empty() {
        anyhow::bail!("没有可测速节点，或所有测速任务均失败");
    }
    let total = results.len();
    let ok = results.iter().filter(|result| result.ok).count();
    let fail = total - ok;
    let latency_values: Vec<_> = results
        .iter()
        .filter_map(|result| result.latency_ms)
        .collect();
    let download_values: Vec<_> = results
        .iter()
        .filter_map(|result| result.download_kbps)
        .collect();
    Ok(SpeedTestSummary {
        total,
        ok,
        fail,
        avg_ms: (!latency_values.is_empty())
            .then(|| latency_values.iter().sum::<i64>() as f64 / latency_values.len() as f64),
        avg_download_kbps: (!download_values.is_empty())
            .then(|| download_values.iter().sum::<f64>() / download_values.len() as f64),
        results,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hostutil::is_public_proxy_host;

    /// 大规模回归：多节点 + 多线程 runtime 走完整 test_all_sources 链路，
    /// 必须在有限时间内完成（曾因 worker 池 sender 未释放而永久挂起）。
    /// 节点用本地回环地址：避免向外网发大量 SYN 探测包影响宿主机网络。
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_all_sources_completes_on_many_nodes() {
        let path = std::env::temp_dir().join(format!("vproxy-scale-{}.db", uuid::Uuid::new_v4()));
        let db = Database::connect(path.to_str().unwrap()).await.unwrap();
        let now = chrono::Utc::now();
        let nodes: Vec<Node> = (0..2000)
            .map(|i| Node {
                id: format!("scale-node-{i}"),
                source_id: Some(format!("src-{}", i % 5)),
                protocol: "ss".into(),
                name: format!("node-{i}"),
                server: "127.0.0.1".into(),
                port: (1000 + i % 60000) as u16,
                raw: format!("ss://scale-{i}"),
                config: serde_json::json!({"password": format!("pw-{i}"), "cipher": "aes-256-gcm"}),
                country: None,
                latency_ms: None,
                latency_ok: None,
                download_kbps: None,
                latency_kernel: None,
                latency_test_kind: None,
                latency_tested_at: None,
                created_at: now,
                updated_at: now,
            })
            .collect();
        let imported = db.import_nodes(&nodes).await.unwrap();
        assert_eq!(imported, 2000);

        let tester = SpeedTester::new(db.clone(), TaskTracker::default());
        let opts = SpeedTestOptions {
            tcp_ping_only: true,
            ..Default::default()
        };
        let summary = tester.test_all_sources(opts).await.unwrap();
        assert_eq!(summary.total, 2000);
        assert_eq!(summary.ok + summary.fail, 2000);

        drop(db);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[test]
    fn udp_proxy_protocols_skip_tcp_prefilter() {
        for protocol in [
            "hysteria",
            "hysteria2",
            "hy2",
            "tuic",
            "wireguard",
            "wg",
            "masque",
        ] {
            assert!(pipeline::requires_proxy_without_tcp(protocol), "{protocol}");
        }
        for protocol in ["vless", "vmess", "trojan", "ss"] {
            assert!(
                !pipeline::requires_proxy_without_tcp(protocol),
                "{protocol}"
            );
        }
    }

    #[test]
    fn speedtest_intensity_labels_and_modes() {
        assert_eq!(SpeedtestIntensity::default(), SpeedtestIntensity::Standard);
        assert!(!SpeedtestIntensity::Fast.label().is_empty());
        assert!(!SpeedtestIntensity::Standard.label().is_empty());
        assert!(!SpeedtestIntensity::Deep.label().is_empty());
    }

    #[tokio::test]
    async fn probe_rejects_private_host() {
        assert!(!is_public_proxy_host("127.0.0.1"));
        assert!(!is_public_proxy_host("192.168.1.1"));
        assert!(is_public_proxy_host("1.1.1.1"));
    }

    #[tokio::test]
    async fn persists_tcp_prefilter_failure_as_unavailable() {
        let path = std::env::temp_dir().join(format!(
            "vproxy-prefilter-failure-{}.db",
            uuid::Uuid::new_v4()
        ));
        let db = Database::connect(path.to_str().unwrap()).await.unwrap();
        let now = chrono::Utc::now();
        let node = Node {
            id: "prefilter-failure".into(),
            source_id: None,
            protocol: "ss".into(),
            name: "prefilter failure".into(),
            server: "127.0.0.1".into(),
            port: 80,
            raw: "ss://prefilter-failure".into(),
            config: serde_json::json!({}),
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
        db.import_nodes(&[node]).await.unwrap();

        let tester = SpeedTester::new(db.clone(), TaskTracker::default());
        let summary = tester
            .test_many(
                Some(vec!["prefilter-failure".into()]),
                SpeedTestOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!((summary.ok, summary.fail), (0, 1));

        let stored = db.get_node("prefilter-failure").await.unwrap().unwrap();
        assert_eq!(stored.latency_ok, Some(false));
        assert_eq!(stored.latency_test_kind.as_deref(), Some("tcp_prefilter"));

        drop(db);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[tokio::test]
    async fn tcp_ping_only_mode_records_tcp_ping_kind() {
        let path =
            std::env::temp_dir().join(format!("vproxy-tcp-ping-{}.db", uuid::Uuid::new_v4()));
        let db = Database::connect(path.to_str().unwrap()).await.unwrap();
        let now = chrono::Utc::now();
        let node = Node {
            id: "tcp-ping-node".into(),
            source_id: None,
            protocol: "ss".into(),
            name: "tcp ping node".into(),
            server: "127.0.0.1".into(),
            port: 80,
            raw: "ss://tcp-ping-node".into(),
            config: serde_json::json!({}),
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
        db.import_nodes(&[node]).await.unwrap();

        let tester = SpeedTester::new(db.clone(), TaskTracker::default());
        let opts = SpeedTestOptions {
            tcp_ping_only: true,
            ..Default::default()
        };
        let summary = tester
            .test_many(Some(vec!["tcp-ping-node".into()]), opts)
            .await
            .unwrap();
        assert_eq!(summary.total, 1);

        let stored = db.get_node("tcp-ping-node").await.unwrap().unwrap();
        assert_eq!(stored.latency_test_kind.as_deref(), Some("tcp_ping"));

        drop(db);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[tokio::test]
    async fn speedtester_cancellation_controls() {
        let path = std::env::temp_dir().join(format!("vproxy-cancel-{}.db", uuid::Uuid::new_v4()));
        let db = Database::connect(path.to_str().unwrap()).await.unwrap();
        let tester = SpeedTester::new(db.clone(), TaskTracker::default());
        assert!(!tester.is_cancelled());
        tester.cancel();
        assert!(tester.is_cancelled());
        tester.reset_cancel();
        assert!(!tester.is_cancelled());
        drop(db);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    #[test]
    fn physical_egress_key_differentiates_cdn_and_credentials() {
        let now = chrono::Utc::now();
        let node_a = Node {
            id: "n1".into(),
            source_id: None,
            protocol: "vless".into(),
            name: "US-01".into(),
            server: "104.16.88.99".into(),
            port: 443,
            raw: "".into(),
            config: serde_json::json!({
                "uuid": "uuid-1111",
                "sni": "us.example.com",
                "path": "/us"
            }),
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
        let node_b = Node {
            id: "n2".into(),
            source_id: None,
            protocol: "vless".into(),
            name: "JP-01".into(),
            server: "104.16.88.99".into(),
            port: 443,
            raw: "".into(),
            config: serde_json::json!({
                "uuid": "uuid-2222",
                "sni": "jp.example.com",
                "path": "/jp"
            }),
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
        let key_a =
            pipeline::node_physical_egress_key(&node_a, Some("104.16.88.99".parse().unwrap()));
        let key_b =
            pipeline::node_physical_egress_key(&node_b, Some("104.16.88.99".parse().unwrap()));
        assert_ne!(
            key_a, key_b,
            "CDN Anycast 节点的聚类特征必须区分 SNI、路径与凭证"
        );
    }

    #[test]
    fn reaches_proxy_stage_tolerates_polluted_dns() {
        let res = LatencyResult {
            id: "test".into(),
            name: "test".into(),
            server: "polluted.example.com".into(),
            port: 443,
            ok: false,
            latency_ms: None,
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: None,
            message: "timeout 2500ms".into(),
        };
        // 模拟 DNS 被投毒解析为 127.0.0.1
        let polluted_addrs = Ok(vec!["127.0.0.1:443".parse().unwrap()]);
        assert!(
            pipeline::reaches_proxy_stage(&res, Some(&polluted_addrs)),
            "被投毒的域名应放行进入第二阶段真实内核测试"
        );
    }

    #[tokio::test]
    async fn speedtester_fork_isolates_cancel_state() {
        let path =
            std::env::temp_dir().join(format!("vproxy-fork-cancel-{}.db", uuid::Uuid::new_v4()));
        let db = Database::connect(path.to_str().unwrap()).await.unwrap();
        let tasks = TaskTracker::default();
        let tester_a = SpeedTester::new(db, tasks);
        let tester_b = tester_a.fork();

        let (token_a, _guard_a) = tester_a.register_run_cancel();
        let (token_b, _guard_b) = tester_b.register_run_cancel();

        tester_a.cancel();
        assert!(token_a.load(Ordering::Relaxed));
        assert!(tester_a.is_cancelled());
        assert!(!token_b.load(Ordering::Relaxed));
        assert!(!tester_b.is_cancelled());

        drop(_guard_a);
        drop(_guard_b);
        drop(tester_a);
        drop(tester_b);
        for suffix in ["", "-wal", "-shm"] {
            let p = format!("{}{}", path.to_string_lossy(), suffix);
            let _ = std::fs::remove_file(p);
        }
    }
}
