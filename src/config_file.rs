//! 统一配置文件引擎（`data/vproxy.yaml`）。
//!
//! 让用户或 AI 只修改一个 YAML/JSON 配置文件，即可操纵软件内的全部配置项：
//! - `routing`: 代理模式、入站/控制端口、分流策略、DNS、TUN、分流规则、策略组、端口转发、节点选择、链式代理
//! - `settings`: 主题外观、缩放、开机自启、自动拉取/测速、故障切换、HTTP API、Gist 参数等全部应用偏好
//! - `sources`: 订阅源列表（增/改/启停/规则模板，可选 `delete_missing_sources: true` 清理移除源）
//! - `custom_nodes`: 自建/手动节点（幂等同步）
//!
//! 支持：
//! 1. **局部补丁与全量编辑兼容**：可只写 `routing: { allow_lan: true, mixed_port: 7890 }`，未提及字段保持当前数据库状态。
//! 2. **按节点名称选节点**：修改 `routing.selected_node_name` / `chain_*_node_name` 时自动解析并绑定节点 ID 与快照。
//! 3. **双向防回环同步**：外部保存 `data/vproxy.yaml` 后热加载生效；在 GUI 或 HTTP API 内修改保存后自动回写 `data/vproxy.yaml`。

use crate::db::{Database, UNGROUPED_SOURCE_ID};
use crate::models::{AppSettings, CreateSource, Node, Source, UpdateSettings, UpdateSource};
use crate::profile::{
    export_unified_profile, to_yaml, ProfileCustomNode, ProfileSource, UnifiedProfile,
};
use crate::proxy::types::MihomoConfigOptions;
use crate::proxy::ProxyManager;
use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};
use tokio::sync::{watch, Mutex as AsyncMutex};

/// 标准主配置文件名（位于 `data_root()` 下，与 `vproxy.db` 同目录）。
pub const DEFAULT_CONFIG_FILE_NAME: &str = "vproxy.yaml";

const CONFIG_FILE_HEADER: &str = "\
# =====================================================================\n\
# VProxy 统一配置文件（YAML / 亦兼容 JSON）\n\
# 直接编辑并保存此文件即可调整所有配置；运行期间支持约 2 秒内自动热重载。\n\
#\n\
# 支持片段化编辑（只需改动关心的字段），主要段落：\n\
#   routing      : 代理工作模式 / 入站端口 / 分流规则 / DNS / TUN / 策略组 / 节点选择\n\
#   settings     : 主题外观 / 缩放 / 开机自启 / 自动测速 / 故障切换 / API 开关等\n\
#   sources      : 订阅源列表（可通过 enabled: true/false 启停或新增订阅）\n\
#   custom_nodes : 自建节点列表\n\
#   delete_missing_sources: false  # 设为 true 时，删除不在 sources 列表中的订阅源\n\
# =====================================================================\n\n";

/// 配置变更应用结果摘要（供 CLI / HTTP API / GUI 返回）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ConfigApplyReport {
    pub routing_updated: bool,
    pub settings_updated: bool,
    pub sources_added: usize,
    pub sources_updated: usize,
    pub sources_deleted: usize,
    pub custom_nodes_imported: usize,
    pub runtime_reloaded: bool,
    pub reconnect_required: bool,
    pub node_switched: bool,
}

static ACTIVE_CONTROLLER: OnceLock<ConfigFileController> = OnceLock::new();

/// 注册当前进程活跃的主配置文件控制器（由启动流程调用一次）。
pub fn set_active_controller(controller: ConfigFileController) {
    let _ = ACTIVE_CONTROLLER.set(controller);
}

/// 获取当前进程已注册的主配置文件控制器（无头库测试或未初始化时返回 `None`）。
pub fn active_controller() -> Option<ConfigFileController> {
    ACTIVE_CONTROLLER.get().cloned()
}

/// 后台把最新数据库状态镜像回 `data/vproxy.yaml`（用于 GUI/API 修改保存后的静默同步）。
pub fn spawn_sync_from_db(db: Database) {
    let Some(controller) = active_controller() else {
        return;
    };
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async move {
            if let Err(error) = controller.sync_from_db(&db).await {
                tracing::warn!(%error, "同步数据库配置到 vproxy.yaml 失败");
            }
        });
    }
}

/// 默认主配置文件路径（`<data_root>/vproxy.yaml`）。
pub fn default_config_file_path() -> PathBuf {
    crate::data_root().join(DEFAULT_CONFIG_FILE_NAME)
}

/// 解析主配置文件路径：CLI `--config-file` > `VPROXY_CONFIG_FILE` 环境变量 > 默认路径。
pub fn resolve_config_file_path(explicit: Option<&Path>) -> PathBuf {
    if let Some(path) = explicit {
        return path.to_path_buf();
    }
    if let Some(env_path) = std::env::var_os("VPROXY_CONFIG_FILE") {
        if !env_path.is_empty() {
            return PathBuf::from(env_path);
        }
    }
    default_config_file_path()
}

/// 将 YAML 或 JSON 配置文本解析为通用 JSON Value（要求顶层为对象，兼容 Windows UTF-8 BOM）。
fn parse_config_to_value(content: &str) -> Result<Value> {
    let trimmed = content.trim_start_matches('\u{FEFF}').trim();
    if trimmed.is_empty() {
        anyhow::bail!("配置文件内容为空");
    }
    let val: Value = if trimmed.starts_with('{') {
        serde_json::from_str(trimmed)
            .or_else(|_| serde_yaml::from_str(trimmed))
            .context("解析 JSON/YAML 配置文件失败")?
    } else {
        serde_yaml::from_str(trimmed).context("解析 YAML 配置文件失败")?
    };
    if !val.is_object() {
        anyhow::bail!("配置文件顶层必须是键值对象（mapping/object）");
    }
    Ok(val)
}

/// 递归合并补丁：Object 按键增量合并，标量/数组按补丁值覆盖。
pub fn deep_merge_json(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(base_map), Value::Object(patch_map)) => {
            for (k, v) in patch_map {
                match base_map.get_mut(k) {
                    Some(existing) => deep_merge_json(existing, v),
                    None => {
                        base_map.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (base_slot, patch_val) => {
            *base_slot = patch_val.clone();
        }
    }
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn is_config_field_present(patch_obj: &serde_json::Map<String, Value>, key: &str) -> bool {
    patch_obj.get(key).is_some_and(|v| !v.is_null())
}

async fn resolve_node_by_name_or_id(db: &Database, node_name: &str) -> Result<Option<Node>> {
    let trimmed = node_name.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if let Some(node) = db.get_node(trimmed).await? {
        return Ok(Some(node));
    }
    let candidates = db.find_candidate_nodes_by_name(trimmed).await?;
    Ok(candidates.into_iter().next())
}

fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("创建配置目录失败: {}", parent.display()))?;
    }
    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("vproxy.yaml"),
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);
    if std::fs::write(&tmp_path, bytes).is_ok() {
        if std::fs::rename(&tmp_path, path).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_file(&tmp_path);
    }
    std::fs::write(path, bytes).with_context(|| format!("写入配置文件失败: {}", path.display()))
}

/// 从数据库导出带说明注释头的完整 `vproxy.yaml` 文本。
pub async fn export_config_yaml_from_db(db: &Database) -> Result<String> {
    let profile = export_unified_profile(db, None, true).await?;
    let body = to_yaml(&profile)?;
    Ok(format!("{CONFIG_FILE_HEADER}{body}"))
}

async fn apply_sources_section(
    db: &Database,
    sources: &[ProfileSource],
    delete_missing: bool,
    report: &mut ConfigApplyReport,
) -> Result<()> {
    let existing_sources = db.list_sources().await?;
    let mut existing_by_url: HashMap<String, Source> = HashMap::new();
    let mut existing_by_name: HashMap<String, Source> = HashMap::new();
    for s in &existing_sources {
        existing_by_url.insert(s.url_template.clone(), s.clone());
        existing_by_name.insert(s.name.clone(), s.clone());
    }

    let mut matched_ids: HashSet<String> = HashSet::new();
    for src in sources {
        if let Some(existing) = existing_by_url
            .get(&src.url)
            .or_else(|| existing_by_name.get(&src.name))
        {
            matched_ids.insert(existing.id.clone());
            db.update_source(
                &existing.id,
                UpdateSource {
                    name: Some(src.name.clone()),
                    url_template: Some(src.url.clone()),
                    enabled: Some(src.enabled),
                    remark: src.remark.clone(),
                    push_disabled: None,
                    user_agent: src.user_agent.clone(),
                },
            )
            .await?;
            if src.rules_yaml.is_some() || src.groups_yaml.is_some() {
                db.update_source_rules_and_groups(
                    &existing.id,
                    src.rules_yaml.as_deref(),
                    src.groups_yaml.as_deref(),
                )
                .await?;
            }
            report.sources_updated += 1;
        } else {
            let created = db
                .create_source(CreateSource {
                    name: src.name.clone(),
                    url_template: src.url.clone(),
                    enabled: src.enabled,
                    remark: src.remark.clone(),
                    user_agent: src.user_agent.clone(),
                })
                .await?;
            matched_ids.insert(created.id.clone());
            if src.rules_yaml.is_some() || src.groups_yaml.is_some() {
                db.update_source_rules_and_groups(
                    &created.id,
                    src.rules_yaml.as_deref(),
                    src.groups_yaml.as_deref(),
                )
                .await?;
            }
            report.sources_added += 1;
        }
    }

    if delete_missing {
        for s in existing_sources {
            if !s.is_imported() && !matched_ids.contains(&s.id) && db.delete_source(&s.id).await? {
                report.sources_deleted += 1;
            }
        }
    }
    Ok(())
}

async fn apply_custom_nodes_section(
    db: &Database,
    custom_nodes: &[ProfileCustomNode],
    report: &mut ConfigApplyReport,
) -> Result<()> {
    if custom_nodes.is_empty() {
        return Ok(());
    }
    let existing = db
        .load_nodes(Some(UNGROUPED_SOURCE_ID))
        .await
        .unwrap_or_default();
    let existing_keys: HashSet<(String, String, u16, String)> = existing
        .iter()
        .map(|n| {
            (
                n.protocol.to_ascii_lowercase(),
                n.server.to_ascii_lowercase(),
                n.port,
                n.name.clone(),
            )
        })
        .collect();
    let existing_raws: HashSet<&str> = existing
        .iter()
        .map(|n| n.raw.trim())
        .filter(|r| !r.is_empty())
        .collect();

    let mut to_import = Vec::new();
    for cn in custom_nodes {
        let key = (
            cn.protocol.to_ascii_lowercase(),
            cn.server.to_ascii_lowercase(),
            cn.port,
            cn.name.clone(),
        );
        let raw_trimmed = cn.raw.trim();
        let already_exists = existing_keys.contains(&key)
            || (!raw_trimmed.is_empty() && existing_raws.contains(raw_trimmed));
        if already_exists {
            continue;
        }
        let now = Utc::now();
        to_import.push(Node {
            id: uuid::Uuid::new_v4().to_string(),
            source_id: None,
            protocol: cn.protocol.clone(),
            name: cn.name.clone(),
            server: cn.server.clone(),
            port: cn.port,
            raw: cn.raw.clone(),
            config: cn.config.clone(),
            country: None,
            latency_ms: None,
            latency_ok: None,
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: None,
            latency_tested_at: None,
            created_at: now,
            updated_at: now,
        });
    }
    if !to_import.is_empty() {
        report.custom_nodes_imported = db.import_nodes(&to_import).await?;
    }
    Ok(())
}

async fn apply_routing_section(
    db: &Database,
    manager: Option<&ProxyManager>,
    routing_patch: &Value,
    report: &mut ConfigApplyReport,
) -> Result<()> {
    let mut current = db.get_proxy_config().await?;
    let prev_selected_id = current.selected_node_id.clone();

    let mut merged_val = serde_json::to_value(&current)?;
    deep_merge_json(&mut merged_val, routing_patch);
    let mut new_routing: MihomoConfigOptions =
        serde_json::from_value(merged_val).context("解析 routing 段落失败")?;

    if let Some(patch_obj) = routing_patch.as_object() {
        // 若用户或 AI 按名称改了 selected_node_name 且没有同时传入新的 selected_node_id，则自动解析并重绑节点
        if is_config_field_present(patch_obj, "selected_node_name")
            && !is_config_field_present(patch_obj, "selected_node_id")
        {
            if let Some(name) = new_routing.selected_node_name.clone() {
                if let Some(node) = resolve_node_by_name_or_id(db, &name).await? {
                    new_routing.selected_node_id = Some(node.id.clone());
                    new_routing.selected_node_name = Some(node.name.clone());
                    new_routing.selected_node_snapshot = Some(node);
                }
            }
        }
        if is_config_field_present(patch_obj, "chain_entry_node_name")
            && !is_config_field_present(patch_obj, "chain_entry_node_id")
        {
            if let Some(name) = new_routing.chain_entry_node_name.clone() {
                if let Some(node) = resolve_node_by_name_or_id(db, &name).await? {
                    new_routing.chain_entry_node_id = Some(node.id);
                    new_routing.chain_entry_node_name = Some(node.name);
                }
            }
        }
        if is_config_field_present(patch_obj, "chain_exit_node_name")
            && !is_config_field_present(patch_obj, "chain_exit_node_id")
        {
            if let Some(name) = new_routing.chain_exit_node_name.clone() {
                if let Some(node) = resolve_node_by_name_or_id(db, &name).await? {
                    new_routing.chain_exit_node_id = Some(node.id);
                    new_routing.chain_exit_node_name = Some(node.name);
                }
            }
        }
    }

    // 保留运行期内存注入字段（不落在配置文件里）
    new_routing.controller_secret = current.controller_secret.clone();
    if new_routing.selected_node_id != prev_selected_id {
        if let Some(ref id) = new_routing.selected_node_id {
            if let Some(node) = db.get_node(id).await? {
                new_routing.selected_node_name = Some(node.name.clone());
                new_routing.selected_node_snapshot = Some(node);
            }
        }
    }
    current = new_routing;
    current.validate()?;
    db.update_proxy_config(&current).await?;
    report.routing_updated = true;

    if let Some(mgr) = manager {
        match mgr.reload_config(current.clone()).await {
            Ok(true) => report.runtime_reloaded = true,
            Ok(false) => report.reconnect_required = true,
            Err(error) => {
                tracing::warn!(%error, "配置文件热重载运行中内核失败，将在下次重启代理后生效");
                report.reconnect_required = true;
            }
        }
        if current.selected_node_id != prev_selected_id && mgr.status().await.kernel_serving() {
            if let Some(ref id) = current.selected_node_id {
                if let Ok(Some(node)) = db.get_node(id).await {
                    if let Err(error) = mgr.switch_node(&node).await {
                        tracing::warn!(%error, node = %node.name, "配置文件切换活动节点失败");
                    } else {
                        report.node_switched = true;
                    }
                }
            }
        }
    }

    Ok(())
}

async fn apply_settings_section(
    db: &Database,
    settings_patch: &Value,
    report: &mut ConfigApplyReport,
) -> Result<()> {
    let current = db.get_settings().await?;
    let mut merged_val = serde_json::to_value(&current)?;
    deep_merge_json(&mut merged_val, settings_patch);
    let mut merged: AppSettings =
        serde_json::from_value(merged_val).context("解析 settings 段落失败")?;
    merged.ui_scale = crate::models::clamp_ui_scale(merged.ui_scale);
    merged.ui_renderer = crate::models::normalize_ui_renderer(&merged.ui_renderer);
    merged.dashboard_ui_mode =
        crate::models::normalize_dashboard_ui_mode(&merged.dashboard_ui_mode);
    merged.auto_fetch_interval_min = merged.auto_fetch_interval_min.clamp(5, 24 * 60);
    merged.fetch_concurrency = merged.fetch_concurrency.clamp(1, 8);
    db.update_settings(UpdateSettings::from(&merged)).await?;
    report.settings_updated = true;
    Ok(())
}

/// 将 YAML / JSON 配置文本直接解析并全量（或局部）合并应用到数据库与运行中代理管理器。
pub async fn apply_config_str_to_db(
    db: &Database,
    manager: Option<&ProxyManager>,
    content: &str,
) -> Result<ConfigApplyReport> {
    let root = parse_config_to_value(content)?;
    let obj = root
        .as_object()
        .ok_or_else(|| anyhow!("配置文件顶层必须是键值对象"))?;

    let delete_missing_sources = obj
        .get("delete_missing_sources")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let mut report = ConfigApplyReport::default();

    if let Some(sources_val) = obj.get("sources").filter(|v| !v.is_null()) {
        let sources: Vec<ProfileSource> =
            serde_json::from_value(sources_val.clone()).context("解析 sources 段落失败")?;
        apply_sources_section(db, &sources, delete_missing_sources, &mut report).await?;
    }

    if let Some(nodes_val) = obj.get("custom_nodes").filter(|v| !v.is_null()) {
        let custom_nodes: Vec<ProfileCustomNode> =
            serde_json::from_value(nodes_val.clone()).context("解析 custom_nodes 段落失败")?;
        apply_custom_nodes_section(db, &custom_nodes, &mut report).await?;
    }

    if let Some(routing_val) = obj.get("routing").filter(|v| !v.is_null()) {
        apply_routing_section(db, manager, routing_val, &mut report).await?;
    }

    if let Some(settings_val) = obj.get("settings").filter(|v| !v.is_null()) {
        apply_settings_section(db, settings_val, &mut report).await?;
    }

    let _ = UnifiedProfile::default_schema_version_check(&root);
    Ok(report)
}

trait SchemaVersionHelper {
    fn default_schema_version_check(root: &Value) -> u32;
}

impl SchemaVersionHelper for UnifiedProfile {
    fn default_schema_version_check(root: &Value) -> u32 {
        root.get("schema_version")
            .and_then(Value::as_u64)
            .map(|v| v as u32)
            .unwrap_or(crate::profile::PROFILE_SCHEMA_VERSION)
    }
}

#[derive(Debug, Default)]
struct ControllerMetaState {
    last_valid_hash: Option<[u8; 32]>,
    last_error_hash: Option<[u8; 32]>,
    last_mtime: Option<SystemTime>,
    last_len: Option<u64>,
}

/// 统一配置文件控制器：管理 `data/vproxy.yaml` 的初始化、防回环写入、热重载监听与变更广播。
#[derive(Clone)]
pub struct ConfigFileController {
    path: PathBuf,
    state: Arc<Mutex<ControllerMetaState>>,
    io_lock: Arc<AsyncMutex<()>>,
    reload_tx: watch::Sender<u64>,
}

impl ConfigFileController {
    pub fn new(path: PathBuf) -> Self {
        let (reload_tx, _) = watch::channel(0u64);
        Self {
            path,
            state: Arc::new(Mutex::new(ControllerMetaState::default())),
            io_lock: Arc::new(AsyncMutex::new(())),
            reload_tx,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.reload_tx.subscribe()
    }

    fn record_hash(&self, hash: [u8; 32], meta: Option<(SystemTime, u64)>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.last_valid_hash = Some(hash);
            guard.last_error_hash = None;
            if let Some((mtime, len)) = meta {
                guard.last_mtime = Some(mtime);
                guard.last_len = Some(len);
            }
        }
    }

    fn bump_reload(&self) {
        let next = self.reload_tx.borrow().wrapping_add(1);
        let _ = self.reload_tx.send(next);
    }

    /// 启动初始化：
    /// - 若配置文件已存在，读取并合并应用到数据库（确保外部离线改动生效）；
    /// - 若尚不存在，从数据库导出完整初始 `vproxy.yaml`。
    pub async fn initialize(
        &self,
        db: &Database,
        manager: Option<&ProxyManager>,
    ) -> Result<Option<ConfigApplyReport>> {
        if self.path.exists() {
            self.reload_if_changed(db, manager, true).await
        } else {
            self.sync_from_db(db).await?;
            Ok(None)
        }
    }

    /// 把当前数据库完整配置回写到配置文件，并同步哈希防止热监听回环。
    pub async fn sync_from_db(&self, db: &Database) -> Result<()> {
        let _guard = self.io_lock.lock().await;
        let yaml = export_config_yaml_from_db(db).await?;
        let bytes = yaml.as_bytes();
        let hash = sha256_bytes(bytes);

        let unchanged = self
            .state
            .lock()
            .ok()
            .and_then(|s| s.last_valid_hash)
            .is_some_and(|prev| prev == hash)
            && self.path.exists();
        if unchanged {
            return Ok(());
        }

        write_bytes_atomic(&self.path, bytes)?;
        let meta = std::fs::metadata(&self.path)
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        self.record_hash(hash, meta);
        Ok(())
    }

    /// 写入并立即应用一段新的配置文件内容（用于 HTTP `PUT /api/config-file` 或 CLI）。
    pub async fn replace_and_apply(
        &self,
        db: &Database,
        manager: Option<&ProxyManager>,
        content: &str,
    ) -> Result<ConfigApplyReport> {
        let _guard = self.io_lock.lock().await;
        let report = apply_config_str_to_db(db, manager, content).await?;
        let canonical = export_config_yaml_from_db(db).await?;
        let bytes = canonical.as_bytes();
        write_bytes_atomic(&self.path, bytes)?;
        let hash = sha256_bytes(bytes);
        let meta = std::fs::metadata(&self.path)
            .ok()
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        self.record_hash(hash, meta);
        self.bump_reload();
        Ok(report)
    }

    /// 检查配置文件是否被外部修改；若发生变化且内容合法则自动应用到数据库与内核。
    pub async fn reload_if_changed(
        &self,
        db: &Database,
        manager: Option<&ProxyManager>,
        force: bool,
    ) -> Result<Option<ConfigApplyReport>> {
        let _guard = self.io_lock.lock().await;
        let meta = match std::fs::metadata(&self.path) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        };
        let modified = meta.modified().ok();
        let len = meta.len();

        if !force {
            let meta_same = self.state.lock().ok().is_some_and(|s| {
                s.last_valid_hash.is_some() && s.last_mtime == modified && s.last_len == Some(len)
            });
            if meta_same {
                return Ok(None);
            }
        }

        let bytes = std::fs::read(&self.path)
            .with_context(|| format!("读取配置文件失败: {}", self.path.display()))?;
        let hash = sha256_bytes(&bytes);
        if !force {
            let hash_same = self.state.lock().ok().is_some_and(|s| {
                s.last_valid_hash == Some(hash) || s.last_error_hash == Some(hash)
            });
            if hash_same {
                if let (Ok(mut s), Some(m)) = (self.state.lock(), modified) {
                    s.last_mtime = Some(m);
                    s.last_len = Some(len);
                }
                return Ok(None);
            }
        }

        let content = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(err) => {
                if let Ok(mut s) = self.state.lock() {
                    s.last_error_hash = Some(hash);
                }
                return Err(anyhow!("配置文件不是有效的 UTF-8 文本: {err}"));
            }
        };

        match apply_config_str_to_db(db, manager, &content).await {
            Ok(report) => {
                let meta_pair = modified.map(|m| (m, len));
                self.record_hash(hash, meta_pair);
                self.bump_reload();
                Ok(Some(report))
            }
            Err(error) => {
                if let Ok(mut s) = self.state.lock() {
                    s.last_error_hash = Some(hash);
                }
                Err(error)
            }
        }
    }

    /// 启动后台热监听协程：每 2 秒极轻量检测文件变更，外部保存后立即生效。
    pub fn spawn_watcher(
        &self,
        db: Database,
        manager: Option<ProxyManager>,
    ) -> tokio::task::JoinHandle<()> {
        let controller = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(2));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            // 跳过首拍（启动时已经 initialize 过了）
            ticker.tick().await;
            loop {
                ticker.tick().await;
                match controller
                    .reload_if_changed(&db, manager.as_ref(), false)
                    .await
                {
                    Ok(Some(report)) => {
                        tracing::info!(
                            path = %controller.path().display(),
                            routing_updated = report.routing_updated,
                            settings_updated = report.settings_updated,
                            sources_added = report.sources_added,
                            sources_updated = report.sources_updated,
                            sources_deleted = report.sources_deleted,
                            runtime_reloaded = report.runtime_reloaded,
                            node_switched = report.node_switched,
                            "检测到主配置文件外部修改，已自动热重载生效"
                        );
                    }
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(
                            path = %controller.path().display(),
                            %error,
                            "配置文件外部修改解析/应用失败，已保留原生效配置"
                        );
                    }
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn temp_db(name: &str) -> (Database, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("vproxy_cfg_file_{}_{}", name, uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("test.db").to_string_lossy().replace('\\', "/");
        let db = Database::connect(&db_path).await.unwrap();
        (db, dir)
    }

    #[tokio::test]
    async fn partial_yaml_patch_updates_routing_and_settings_without_losing_existing_fields() {
        let (db, dir) = temp_db("partial").await;
        let mut init_cfg = db.get_proxy_config().await.unwrap();
        init_cfg.hop_ports = "30000-35000".into();
        init_cfg.udp_port_hopping = true;
        db.update_proxy_config(&init_cfg).await.unwrap();

        let partial = "\u{FEFF}routing:\n  allow_lan: true\n  mixed_port: 17890\nsettings:\n  auto_failover: true\n  ui_scale: 1.25\n";
        let report = apply_config_str_to_db(&db, None, partial).await.unwrap();
        assert!(report.routing_updated);
        assert!(report.settings_updated);

        let updated_cfg = db.get_proxy_config().await.unwrap();
        assert!(updated_cfg.allow_lan);
        assert_eq!(updated_cfg.mixed_port, 17890);
        // 未出现在补丁里的已有字段必须完好保留
        assert_eq!(updated_cfg.hop_ports, "30000-35000");
        assert!(updated_cfg.udp_port_hopping);

        let updated_settings = db.get_settings().await.unwrap();
        assert!(updated_settings.auto_failover);
        assert!((updated_settings.ui_scale - 1.25).abs() < 0.001);

        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn smart_node_name_resolution_binds_selected_node_id_and_snapshot() {
        let (db, dir) = temp_db("node_name").await;
        let now = Utc::now();
        let src = db
            .create_source(CreateSource {
                name: "sub".into(),
                url_template: "https://example.com/sub".into(),
                enabled: true,
                remark: None,
                user_agent: None,
            })
            .await
            .unwrap();
        let node = Node {
            id: "node-hk-01".into(),
            source_id: Some(src.id),
            protocol: "vless".to_string(),
            name: "香港专线-01".into(),
            server: "1.2.3.4".into(),
            port: 443,
            raw: "vless://uuid@1.2.3.4:443#香港专线-01".into(),
            config: serde_json::json!({"type": "vless"}),
            country: Some("HK".into()),
            latency_ms: Some(45),
            latency_ok: Some(true),
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: None,
            latency_tested_at: None,
            created_at: now,
            updated_at: now,
        };
        db.import_nodes(&[node]).await.unwrap();

        let patch = r#"
routing:
  selected_node_name: "香港专线-01"
"#;
        apply_config_str_to_db(&db, None, patch).await.unwrap();
        let cfg = db.get_proxy_config().await.unwrap();
        assert_eq!(cfg.selected_node_id.as_deref(), Some("node-hk-01"));
        assert_eq!(cfg.selected_node_name.as_deref(), Some("香港专线-01"));
        assert_eq!(
            cfg.selected_node_snapshot.as_ref().map(|n| n.id.as_str()),
            Some("node-hk-01")
        );

        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn idempotent_custom_nodes_and_delete_missing_sources() {
        let (db, dir) = temp_db("idempotent").await;
        let yaml = r#"
sources:
  - name: 源A
    url: https://example.com/a.yaml
    enabled: true
  - name: 源B
    url: https://example.com/b.yaml
    enabled: false
custom_nodes:
  - name: 自建1
    protocol: ss
    server: 9.9.9.9
    port: 8388
    raw: ss://aes-256-gcm:pass@9.9.9.9:8388#自建1
    config: { type: ss }
"#;
        let r1 = apply_config_str_to_db(&db, None, yaml).await.unwrap();
        assert_eq!(r1.sources_added, 2);
        assert_eq!(r1.custom_nodes_imported, 1);

        // 重复应用同一份文件不得产生重复自建节点
        let r2 = apply_config_str_to_db(&db, None, yaml).await.unwrap();
        assert_eq!(r2.sources_added, 0);
        assert_eq!(r2.sources_updated, 2);
        assert_eq!(r2.custom_nodes_imported, 0);
        assert_eq!(
            db.load_nodes(Some(UNGROUPED_SOURCE_ID))
                .await
                .unwrap()
                .len(),
            1
        );

        // 开启 delete_missing_sources 且删掉 源B
        let pruned_yaml = r#"
delete_missing_sources: true
sources:
  - name: 源A
    url: https://example.com/a.yaml
    enabled: true
"#;
        let r3 = apply_config_str_to_db(&db, None, pruned_yaml)
            .await
            .unwrap();
        assert_eq!(r3.sources_deleted, 1);
        let remaining: Vec<_> = db
            .list_sources()
            .await
            .unwrap()
            .into_iter()
            .filter(|s| !s.is_imported())
            .collect();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].name, "源A");

        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn controller_roundtrip_initialize_sync_and_reload_detects_external_edit() {
        let (db, dir) = temp_db("ctrl").await;
        let cfg_path = dir.join("vproxy.yaml");
        let ctrl = ConfigFileController::new(cfg_path.clone());
        let rx = ctrl.subscribe();

        // 首次启动文件不存在 -> 自动从 DB 物化
        assert!(ctrl.initialize(&db, None).await.unwrap().is_none());
        assert!(cfg_path.exists());

        // 若无外部修改，reload_if_changed 必须返回 None（零回环）
        assert!(ctrl
            .reload_if_changed(&db, None, false)
            .await
            .unwrap()
            .is_none());

        // 模拟 AI/外部修改保存文件
        std::fs::write(
            &cfg_path,
            "routing:\n  allow_lan: true\n  mixed_port: 19988\nsettings:\n  ui_dark: true\n",
        )
        .unwrap();
        let report = ctrl
            .reload_if_changed(&db, None, false)
            .await
            .unwrap()
            .expect("应当检测到外部修改并重载");
        assert!(report.routing_updated);
        assert!(report.settings_updated);
        assert!(rx.has_changed().unwrap());

        let cfg = db.get_proxy_config().await.unwrap();
        assert!(cfg.allow_lan);
        assert_eq!(cfg.mixed_port, 19988);

        // sync_from_db 回写全量配置后，再次 reload_if_changed 不得回环触发
        ctrl.sync_from_db(&db).await.unwrap();
        assert!(ctrl
            .reload_if_changed(&db, None, false)
            .await
            .unwrap()
            .is_none());

        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
