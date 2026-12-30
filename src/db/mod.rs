pub(crate) mod export;
pub(crate) mod node_index;
pub(crate) mod nodes;
pub(crate) mod schema;
pub(crate) mod settings;
pub(crate) mod sources;
pub(crate) mod speedtest;
pub(crate) mod stats;
pub(crate) mod telemetry;

use crate::models::{Node, NodeSummary};
use anyhow::{Context, Result};
use chrono::Utc;
use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
    Row, SqlitePool,
};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;
use uuid::Uuid;

pub use crate::constants::network::UNGROUPED_SOURCE_ID;

#[derive(Clone)]
pub struct Database {
    pub(crate) pool: SqlitePool,
    pub(crate) node_root: PathBuf,
    /// 按来源缓存已打开的节点库连接池。每次新建池（含迁移检查）要上百毫秒，
    /// 全量扫描 35+ 个分源库时逐次新建是启动 scrub 和首页加载慢的主因。
    /// 克隆共享同一缓存；删除/换名库文件前必须先 take/close 对应池。
    pub(crate) node_pools: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<String, (SqlitePool, std::time::Instant)>>,
    >,
    /// 全局节点摘要内存级预热缓存（NodeSummary Cache）。
    /// 解决跨分片无条件扫描导致筛选极慢的瓶颈，使节点池多维过滤、排序与分页达到 1ms 级极速响应。
    pub(crate) node_summaries_cache:
        std::sync::Arc<tokio::sync::RwLock<Option<std::sync::Arc<Vec<NodeSummary>>>>>,
    /// 同一分片库写入互斥锁（按 stem 维度串行化 replace/accumulate，避免并发重命名 .bak/.tmp）。
    pub(crate) source_write_locks: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>>,
    >,
    /// 按分片 stem 串行化首次打开/迁移节点池，避免并发 cache miss 重复建池覆盖。
    pub(crate) node_pool_open_locks: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>>,
    >,
    /// 串行化 node_index 全量重建，避免并发操作临时表 `node_index_new` 互相覆盖。
    pub(crate) node_index_rebuild_lock: std::sync::Arc<tokio::sync::Mutex<()>>,
    /// 索引失效单调代次：防 rebuild 扫描中途发生写库失效，却把 built_at 误标成新鲜。
    pub(crate) node_index_epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

/// 转义 SQLite `LIKE ... ESCAPE '\'` 模式中的通配符（`\`、`%`、`_`），确保关键字按字面匹配。
pub(crate) fn escape_like_pattern(raw: &str) -> String {
    let mut escaped = String::with_capacity(raw.len() + 2);
    escaped.push('%');
    for ch in raw.chars() {
        match ch {
            '\\' | '%' | '_' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            _ => escaped.push(ch),
        }
    }
    escaped.push('%');
    escaped
}

impl Database {
    pub async fn connect(db_path: &str) -> Result<Self> {
        if let Some(parent) = Path::new(db_path).parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("create db dir {}", parent.display()))?;
            }
        }
        let url = format!("sqlite://{db_path}?mode=rwc");
        let options = SqliteConnectOptions::from_str(&url)?
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(10))
            .pragma("cache_size", "-2000")
            .pragma("temp_store", "1")
            .pragma("mmap_size", "0");
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options)
            .await
            .with_context(|| format!("connect sqlite {url}"))?;
        let base_node_root = Path::new(db_path)
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("subscriptions");
        // Unit tests share the system temp directory and run in parallel; isolate their
        // subscription files while production keeps the documented data/subscriptions path.
        let node_root = if cfg!(test) {
            base_node_root.join(Uuid::new_v4().to_string())
        } else {
            base_node_root
        };
        std::fs::create_dir_all(&node_root)
            .with_context(|| format!("create subscription db dir {}", node_root.display()))?;
        // 启动崩溃恢复 + 残留清理：若上次替换分片时在 rename(.bak) 与 rename(.tmp -> target) 之间崩溃，
        // 先用 `.{source_id}-{uuid}.bak` 还原缺失的分片 `.db`，确认目标存在后再清掉残留的 `.tmp` / `.bak`。
        recover_or_prune_subscription_temp_files(&node_root);
        let db = Self {
            pool,
            node_root,
            node_pools: std::sync::Arc::new(
                std::sync::Mutex::new(std::collections::HashMap::new()),
            ),
            node_summaries_cache: std::sync::Arc::new(tokio::sync::RwLock::new(None)),
            source_write_locks: std::sync::Arc::new(std::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
            node_pool_open_locks: std::sync::Arc::new(std::sync::Mutex::new(
                std::collections::HashMap::new(),
            )),
            node_index_rebuild_lock: std::sync::Arc::new(tokio::sync::Mutex::new(())),
            node_index_epoch: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
        };
        db.migrate().await?;
        let _ = db.prune_telemetry().await;
        Ok(db)
    }

    /// 获取缓存中的全量节点摘要
    pub(crate) async fn get_cached_node_summaries(
        &self,
    ) -> Option<std::sync::Arc<Vec<NodeSummary>>> {
        let cache = self.node_summaries_cache.read().await;
        cache.clone()
    }

    /// 写入/更新全量节点摘要缓存
    pub(crate) async fn set_cached_node_summaries(
        &self,
        summaries: std::sync::Arc<Vec<NodeSummary>>,
    ) {
        let mut cache = self.node_summaries_cache.write().await;
        *cache = Some(summaries);
    }

    /// 失效节点摘要缓存（节点新增/更新/删除/测速完成时触发）
    pub async fn invalidate_node_cache(&self) {
        let mut cache = self.node_summaries_cache.write().await;
        *cache = None;
    }

    fn scoped_mutex(
        locks: &std::sync::Mutex<
            std::collections::HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>,
        >,
        key: &str,
    ) -> std::sync::Arc<tokio::sync::Mutex<()>> {
        let mut map = locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(key.to_string())
            .or_insert_with(|| std::sync::Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// 按分片 stem 获取或创建异步写入锁。
    pub(crate) fn source_write_lock(&self, stem: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
        Self::scoped_mutex(&self.source_write_locks, stem)
    }

    /// 节点库缓存键：`None`（未分组）用固定哨兵，避免与真实来源 id 撞车。
    pub(crate) fn node_pool_cache_key(source_id: Option<&str>) -> String {
        Self::node_db_stem(source_id)
    }

    /// 分库文件名（不含扩展名）。`source_id` 可能来自 HTTP 查询参数，因此只接受
    /// UUID/哨兵形状的字符集；带 `/`、`\`、`..` 的一律归到未分组库，杜绝
    /// `node_root.join` 跑到目录外面去建库。
    pub(crate) fn node_db_stem(source_id: Option<&str>) -> String {
        let valid = |id: &str| {
            !id.is_empty()
                && !id.starts_with('.')
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        match source_id {
            Some(id) if valid(id) => id.to_owned(),
            Some(id) => {
                tracing::warn!(id, "非法 source_id，已按未分组节点库处理");
                UNGROUPED_SOURCE_ID.to_owned()
            }
            None => UNGROUPED_SOURCE_ID.to_owned(),
        }
    }

    pub(crate) fn node_db_path(&self, source_id: Option<&str>) -> PathBuf {
        self.node_root
            .join(format!("{}.db", Self::node_db_stem(source_id)))
    }

    async fn open_node_pool_inner(
        &self,
        source_id: Option<&str>,
        create_if_missing: bool,
    ) -> Result<Option<SqlitePool>> {
        let key = Self::node_pool_cache_key(source_id);
        {
            let mut pools = self.node_pools.lock().unwrap();
            if let Some((pool, last_used)) = pools.get_mut(&key) {
                if !pool.is_closed() {
                    *last_used = std::time::Instant::now();
                    return Ok(Some(pool.clone()));
                } else {
                    pools.remove(&key);
                }
            }
        }
        // 同分片首次打开与换名串行化：在 open_lock 内检查磁盘存在性并建池，避免并发写库换名期间建出空库
        let open_lock = Self::scoped_mutex(&self.node_pool_open_locks, &key);
        let _guard = open_lock.lock().await;
        {
            let mut pools = self.node_pools.lock().unwrap();
            if let Some((pool, last_used)) = pools.get_mut(&key) {
                if !pool.is_closed() {
                    *last_used = std::time::Instant::now();
                    return Ok(Some(pool.clone()));
                } else {
                    pools.remove(&key);
                }
            }
        }
        let path = self.node_db_path(source_id);
        if !create_if_missing && !path.exists() {
            return Ok(None);
        }
        let pool = Self::connect_node_pool(&path).await?;
        self.node_pools
            .lock()
            .unwrap()
            .insert(key, (pool.clone(), std::time::Instant::now()));
        Ok(Some(pool))
    }

    pub(crate) async fn open_node_pool(&self, source_id: Option<&str>) -> Result<SqlitePool> {
        self.open_node_pool_inner(source_id, true)
            .await?
            .ok_or_else(|| anyhow::anyhow!("打开节点分片池失败"))
    }

    /// 仅当节点分片库已存在时才打开连接池（避免只读路径因 `mode=rwc` 创建空库文件）。
    pub(crate) async fn open_node_pool_if_exists(
        &self,
        source_id: Option<&str>,
    ) -> Result<Option<SqlitePool>> {
        self.open_node_pool_inner(source_id, false).await
    }

    /// 打开（不缓存）一个节点库连接池，`open_node_pool` 的底层实现。
    pub(crate) async fn connect_node_pool(path: &Path) -> Result<SqlitePool> {
        let url = format!(
            "sqlite://{}?mode=rwc",
            path.to_string_lossy().replace('\\', "/")
        );
        let options = SqliteConnectOptions::from_str(&url)?
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(10))
            .pragma("cache_size", "-512")
            .pragma("temp_store", "1")
            .pragma("mmap_size", "0");
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .with_context(|| format!("connect subscription sqlite {}", path.display()))?;
        Self::migrate_node_pool(&pool).await?;
        Ok(pool)
    }

    /// 取出缓存的节点库连接池（不关闭）。库文件即将被换名/删除前必须调用：
    /// Windows 上打开着的 SQLite 句柄会让 rename/remove_file 失败。
    pub(crate) async fn take_node_pool(
        &self,
        source_id: Option<&str>,
    ) -> Result<Option<SqlitePool>> {
        let key = Self::node_pool_cache_key(source_id);
        if let Some((pool, _)) = self.node_pools.lock().unwrap().remove(&key) {
            return Ok(Some(pool));
        }
        let path = self.node_db_path(source_id);
        if !path.exists() {
            return Ok(None);
        }
        Ok(Some(Self::connect_node_pool(&path).await?))
    }

    /// 关闭并移除缓存的节点库连接池。删除库文件前必须调用。
    pub(crate) async fn close_node_pool(&self, source_id: Option<&str>) {
        let key = Self::node_pool_cache_key(source_id);
        let entry = self.node_pools.lock().unwrap().remove(&key);
        if let Some((pool, _)) = entry {
            let _ = pool.close().await;
        }
    }

    /// 整理所有缓存的节点库连接池：淘汰长期闲置的分库池（仅从缓存摘除、依靠最后一个引用 Drop 自动关闭，
    /// 绝不对并发持有者破坏性调用 pool.close()），并在保留池及主库上释放未使用缓存页。
    pub async fn trim_cached_pools(&self) {
        self.trim_cached_pools_with_limits(Duration::from_secs(90), 6)
            .await;
    }

    pub(crate) async fn trim_cached_pools_with_limits(&self, max_idle: Duration, keep_max: usize) {
        let (kept_pools, _evicted): (Vec<SqlitePool>, Vec<SqlitePool>) = {
            let mut pools = self.node_pools.lock().unwrap();
            let mut ordered: Vec<(String, std::time::Instant)> =
                pools.iter().map(|(k, (_, ts))| (k.clone(), *ts)).collect();
            ordered.sort_by_key(|a| std::cmp::Reverse(a.1));

            let mut keep_keys = std::collections::HashSet::new();
            for (k, ts) in ordered {
                if keep_keys.len() < keep_max && ts.elapsed() <= max_idle {
                    keep_keys.insert(k);
                }
            }

            let evict_keys: Vec<String> = pools
                .keys()
                .filter(|k| !keep_keys.contains(*k))
                .cloned()
                .collect();
            let mut evicted = Vec::with_capacity(evict_keys.len());
            for k in evict_keys {
                if let Some((pool, _)) = pools.remove(&k) {
                    evicted.push(pool);
                }
            }
            let kept = pools.values().map(|(p, _)| p.clone()).collect();
            (kept, evicted)
        };
        for pool in kept_pools {
            if !pool.is_closed() {
                let _ = sqlx::query("PRAGMA shrink_memory;").execute(&pool).await;
            }
        }
        // 同时释放主库连接池中未使用的缓存页与归档 WAL
        let _ = sqlx::query("PRAGMA wal_checkpoint(PASSIVE);")
            .execute(&self.pool)
            .await;
        let _ = sqlx::query("PRAGMA shrink_memory;")
            .execute(&self.pool)
            .await;
        // 同步清空任何滞留的全量节点摘要内存缓存，确保闲置/托盘时不常驻节点副本
        self.invalidate_node_cache().await;
    }

    pub(crate) async fn find_node_pool(&self, id: &str) -> Result<Option<SqlitePool>> {
        // 只有真的不知道节点属于哪个源时才走这里。所有分库并发查，避免 34 次串行往返。
        let mut tasks = tokio::task::JoinSet::new();
        for scope in self.node_scopes(None).await? {
            let path = self.node_db_path(scope.as_deref());
            if !path.exists() {
                continue;
            }
            let db = self.clone();
            let id = id.to_owned();
            tasks.spawn(async move {
                let Ok(Some(pool)) = db.open_node_pool_if_exists(scope.as_deref()).await else {
                    return None;
                };
                let exists: Option<i64> = sqlx::query_scalar("SELECT 1 FROM nodes WHERE id = ?")
                    .bind(&id)
                    .fetch_optional(&pool)
                    .await
                    .ok()?;
                exists.map(|_| pool)
            });
        }
        while let Some(found) = tasks.join_next().await {
            if let Some(pool) = found.unwrap_or(None) {
                return Ok(Some(pool));
            }
        }
        Ok(None)
    }

    /// 统一枚举并打开所有存在的分库连接池，收敛各业务遍历分片的样板代码。
    pub(crate) async fn active_node_pools(
        &self,
        source_id: Option<&str>,
    ) -> Result<Vec<(Option<String>, SqlitePool)>> {
        let scopes = self.node_scopes(source_id).await?;
        let mut pools = Vec::with_capacity(scopes.len());
        for scope in scopes {
            let Some(pool) = self.open_node_pool_if_exists(scope.as_deref()).await? else {
                continue;
            };
            pools.push((scope, pool));
        }
        Ok(pools)
    }

    pub(crate) async fn node_scopes(&self, source_id: Option<&str>) -> Result<Vec<Option<String>>> {
        match source_id {
            Some(UNGROUPED_SOURCE_ID) => Ok(vec![None]),
            Some(id) => Ok(vec![Some(id.to_owned())]),
            None => {
                let mut scopes = self
                    .list_sources()
                    .await?
                    .into_iter()
                    .filter(|s| s.id != UNGROUPED_SOURCE_ID)
                    .map(|source| Some(source.id))
                    .collect::<Vec<_>>();
                scopes.push(None);
                Ok(scopes)
            }
        }
    }
}

pub(crate) fn row_to_node(r: sqlx::sqlite::SqliteRow) -> Node {
    let config_str: String = r.get("config");
    let config = serde_json::from_str(&config_str).unwrap_or(serde_json::json!({}));
    Node {
        id: r.get("id"),
        source_id: r.get("source_id"),
        protocol: r.get("protocol"),
        name: r.get("name"),
        server: r.get("server"),
        port: r.get::<i64, _>("port") as u16,
        raw: r.get("raw"),
        config,
        country: r.get("country"),
        latency_ms: r.get("latency_ms"),
        latency_ok: r.get::<Option<i64>, _>("latency_ok").map(|v| v != 0),
        download_kbps: r.try_get("download_kbps").ok().flatten(),
        latency_kernel: r.get("latency_kernel"),
        latency_test_kind: r.get("latency_test_kind"),
        latency_tested_at: r
            .get::<Option<String>, _>("latency_tested_at")
            .map(|s| parse_dt(&s)),
        created_at: parse_dt(r.get::<String, _>("created_at").as_str()),
        updated_at: parse_dt(r.get::<String, _>("updated_at").as_str()),
    }
}

pub(crate) fn row_to_node_summary(r: sqlx::sqlite::SqliteRow) -> NodeSummary {
    NodeSummary {
        id: r.get("id"),
        source_id: r.get("source_id"),
        protocol: r.get("protocol"),
        name: r.get("name"),
        server: r.get("server"),
        port: r.get::<i64, _>("port") as u16,
        country: r.get("country"),
        latency_ms: r.get("latency_ms"),
        latency_ok: r
            .get::<Option<i64>, _>("latency_ok")
            .map(|value| value != 0),
        download_kbps: r.get("download_kbps"),
        latency_kernel: r.get("latency_kernel"),
        latency_test_kind: r.get("latency_test_kind"),
        latency_tested_at: r
            .get::<Option<String>, _>("latency_tested_at")
            .map(|value| parse_dt(&value)),
        updated_at: parse_dt(r.get::<String, _>("updated_at").as_str()),
    }
}

pub(crate) fn parse_dt(s: &str) -> chrono::DateTime<Utc> {
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now())
}

pub(crate) fn name_quality_score(name: &str) -> i32 {
    let n = name.trim();
    if n.is_empty() {
        return 0;
    }
    let mut score = 10;
    let lower = n.to_ascii_lowercase();
    if lower.contains("telegram")
        || lower.contains("join")
        || lower.contains("http://")
        || lower.contains("https://")
        || lower.contains("t.me")
    {
        score -= 6;
    }
    if n.chars().count() <= 48 {
        score += 2;
    }
    if n.chars().count() > 80 {
        score -= 3;
    }
    score
}

pub(crate) fn dedupe_keep_score(n: &Node) -> i64 {
    let mut score: i64 = 0;
    match n.latency_ok {
        Some(true) => {
            score += 1_000_000;
            if let Some(ms) = n.latency_ms {
                score += 100_000 - ms.clamp(0, 99_999);
            }
        }
        Some(false) => score += 10_000,
        None => score += 50_000,
    }
    if let Some(dl) = n.download_kbps {
        score += (dl.min(10_000.0)) as i64;
    }
    score += name_quality_score(&n.name) as i64;
    score += n.updated_at.timestamp() / 1_000_000;
    score
}

/// 恢复崩溃中断的订阅分片备份 `.{source_id}-{uuid}.bak`（仅当目标 `.db` 缺失时按最新修改时间还原），
/// 并在确认目标存在后清理残留的 `.tmp` / `.tmp-wal` / `.tmp-shm` / `.bak` 临时文件。
pub(crate) fn recover_or_prune_subscription_temp_files(node_root: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(node_root) else {
        return;
    };
    let mut backups: std::collections::HashMap<
        std::path::PathBuf,
        Vec<(std::time::SystemTime, std::path::PathBuf)>,
    > = std::collections::HashMap::new();
    for entry in entries.flatten() {
        let p = entry.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with('.') {
            continue;
        }
        if let Some(inner) = name.strip_prefix('.').and_then(|s| s.strip_suffix(".bak")) {
            // 格式：.{source_id}-{36位uuid}.bak；严格要求 source_id 本身合法，避免畸形名字回落到 __ungrouped__.db
            if inner.len() > 37 && inner.as_bytes()[inner.len() - 37] == b'-' {
                let maybe_uuid = &inner[inner.len() - 36..];
                if uuid::Uuid::parse_str(maybe_uuid).is_ok() {
                    let source_id = &inner[..inner.len() - 37];
                    if Database::node_db_stem(Some(source_id)) == source_id {
                        let target = node_root.join(format!("{source_id}.db"));
                        let mtime = entry
                            .metadata()
                            .and_then(|m| m.modified())
                            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                        backups.entry(target).or_default().push((mtime, p));
                        continue;
                    }
                }
            }
            let _ = std::fs::remove_file(p);
        } else if name.ends_with(".tmp") || name.ends_with(".tmp-wal") || name.ends_with(".tmp-shm")
        {
            let _ = std::fs::remove_file(p);
        }
    }

    for (target, mut candidates) in backups {
        candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
        let mut iter = candidates.into_iter();
        if !target.exists() {
            if let Some((_, newest)) = iter.next() {
                match std::fs::rename(&newest, &target) {
                    Ok(()) => {
                        tracing::warn!(
                            target = %target.display(),
                            "检测到订阅分片缺失，已从最新 .bak 备份自动恢复"
                        );
                    }
                    Err(error) => {
                        tracing::warn!(%error, target = %target.display(), "从 .bak 恢复订阅分片失败");
                        let _ = std::fs::remove_file(newest);
                    }
                }
            }
        }
        for (_, stale) in iter {
            let _ = std::fs::remove_file(stale);
        }
    }
}

#[cfg(test)]
mod temp_recovery_tests {
    use super::recover_or_prune_subscription_temp_files;

    #[test]
    fn restores_missing_shard_from_bak_and_prunes_stale_temp_files() {
        let dir = std::env::temp_dir().join(format!("vproxy-bak-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let uuid_id = uuid::Uuid::new_v4().to_string();
        let bak_old = dir.join(format!(".{uuid_id}-{}.bak", uuid::Uuid::new_v4()));
        std::fs::write(&bak_old, b"shard-old").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(25));
        let bak_new = dir.join(format!(".{uuid_id}-{}.bak", uuid::Uuid::new_v4()));
        std::fs::write(&bak_new, b"shard-new").unwrap();

        let existing_db = dir.join("src-b.db");
        std::fs::write(&existing_db, b"shard-b-new").unwrap();
        let bak_stale = dir.join(format!(".src-b-{}.bak", uuid::Uuid::new_v4()));
        std::fs::write(&bak_stale, b"shard-b-old").unwrap();

        let bak_bad = dir.join(format!("..bad-{}.bak", uuid::Uuid::new_v4()));
        std::fs::write(&bak_bad, b"malformed").unwrap();

        let tmp_stale = dir.join(".src-c-tmp.tmp");
        let tmp_wal = dir.join(".src-c-tmp.tmp-wal");
        let tmp_shm = dir.join(".src-c-tmp.tmp-shm");
        std::fs::write(&tmp_stale, b"partial").unwrap();
        std::fs::write(&tmp_wal, b"wal").unwrap();
        std::fs::write(&tmp_shm, b"shm").unwrap();

        recover_or_prune_subscription_temp_files(&dir);

        assert_eq!(
            std::fs::read(dir.join(format!("{uuid_id}.db"))).unwrap(),
            b"shard-new"
        );
        assert!(!bak_old.exists());
        assert!(!bak_new.exists());
        assert_eq!(std::fs::read(&existing_db).unwrap(), b"shard-b-new");
        assert!(!bak_stale.exists());
        assert!(!bak_bad.exists());
        assert!(!dir
            .join(format!("{}.db", crate::db::UNGROUPED_SOURCE_ID))
            .exists());
        assert!(!tmp_stale.exists());
        assert!(!tmp_wal.exists());
        assert!(!tmp_shm.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests;
