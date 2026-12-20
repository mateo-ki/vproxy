use crate::models::{clamp_ui_scale, AppSettings, UpdateSettings};

/// 系统设置编辑态快照（纯 Rust、与 UI 渲染框架解耦）：
/// 统一承载设置草稿、脏状态判定、控制台面板可见性 CSV 计算与落库补丁生成。
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsEditState {
    pub auto_fetch: bool,
    pub interval_min: u32,
    pub auto_speed: bool,
    pub fetch_concurrency: u32,
    pub fetch_timeout_secs: u32,
    pub speedtest_concurrency: u32,
    pub timeout_ms: u32,
    pub speedtest_download: bool,
    pub download_test_ms: u32,
    pub http_server_enabled: bool,
    pub close_to_tray: bool,
    pub exclude_keywords: String,
    pub failover_latency_ms: u32,
    pub speedtest_parallel_kernels: bool,
    pub speedtest_persistent_kernel: bool,
    pub speedtest_reuse_minutes: u32,
    pub speedtest_conditional_isolation: bool,
    pub speedtest_download_top_n: u32,
    pub speedtest_dedup_egress: bool,
    pub speedtest_tcp_ping_only: bool,
    pub speedtest_url: String,
    pub speedtest_auto_refill: bool,
    pub auto_rearm_system_proxy: bool,
    pub auto_prepare_kernel: bool,
    pub launch_as_admin: bool,
    pub launch_at_startup: bool,
    pub speedtest_added_source: bool,
    pub bandwidth_guard: bool,
    pub bandwidth_min_kbps: u32,
    pub ui_theme: String,
    pub app_icon_style: String,
    pub ui_language: String,
    pub ui_scale: f32,
    pub ui_dark: bool,
    pub sidebar_expanded: bool,
    /// 参与预发：检查更新时也看 GitHub 上标了 prerelease 的 beta（在「关于」页里勾）。
    pub insider_channel: bool,
    pub kernel_source: String,
    pub firewall_auto_allow: bool,
    pub window_size: String,
    pub console_tabs: String,
    pub dashboard_ui_mode: String,
    pub ui_renderer: String,
}

impl SettingsEditState {
    pub fn from_settings(s: &AppSettings) -> Self {
        Self {
            auto_fetch: s.auto_fetch_enabled,
            interval_min: s.auto_fetch_interval_min,
            auto_speed: s.auto_speedtest_enabled,
            fetch_concurrency: s.fetch_concurrency.clamp(1, 8),
            fetch_timeout_secs: s.fetch_timeout_secs,
            speedtest_concurrency: s.speedtest_concurrency,
            timeout_ms: s.speedtest_timeout_ms,
            speedtest_download: s.speedtest_download,
            download_test_ms: s.download_test_ms,
            http_server_enabled: s.http_server_enabled,
            close_to_tray: s.close_to_tray,
            exclude_keywords: s.exclude_keywords.clone(),
            failover_latency_ms: s.failover_latency_ms,
            speedtest_parallel_kernels: s.speedtest_parallel_kernels,
            speedtest_persistent_kernel: s.speedtest_persistent_kernel,
            speedtest_reuse_minutes: s.speedtest_reuse_minutes,
            speedtest_conditional_isolation: s.speedtest_conditional_isolation,
            speedtest_download_top_n: s.speedtest_download_top_n,
            speedtest_dedup_egress: s.speedtest_dedup_egress,
            speedtest_tcp_ping_only: s.speedtest_tcp_ping_only,
            speedtest_url: s.speedtest_url.clone(),
            speedtest_auto_refill: s.speedtest_auto_refill,
            auto_rearm_system_proxy: s.auto_rearm_system_proxy,
            auto_prepare_kernel: s.auto_prepare_kernel,
            launch_as_admin: s.launch_as_admin,
            launch_at_startup: s.launch_at_startup,
            speedtest_added_source: s.speedtest_added_source,
            bandwidth_guard: s.bandwidth_guard,
            bandwidth_min_kbps: s.bandwidth_min_kbps,
            ui_theme: s.ui_theme.clone(),
            app_icon_style: s.app_icon_style.clone(),
            ui_language: s.ui_language.clone(),
            ui_scale: s.ui_scale,
            ui_dark: s.ui_dark,
            sidebar_expanded: s.sidebar_expanded,
            insider_channel: s.insider_channel,
            kernel_source: s.kernel_source.clone(),
            firewall_auto_allow: s.firewall_auto_allow,
            window_size: s.window_size.clone(),
            console_tabs: s.console_tabs.clone(),
            dashboard_ui_mode: s.dashboard_ui_mode.clone(),
            ui_renderer: s.ui_renderer.clone(),
        }
    }

    pub fn is_dirty(&self, s: &AppSettings) -> bool {
        self.auto_fetch != s.auto_fetch_enabled
            || self.interval_min != s.auto_fetch_interval_min
            || self.auto_speed != s.auto_speedtest_enabled
            || self.fetch_concurrency != s.fetch_concurrency
            || self.fetch_timeout_secs != s.fetch_timeout_secs
            || self.speedtest_concurrency != s.speedtest_concurrency
            || self.timeout_ms != s.speedtest_timeout_ms
            || self.speedtest_download != s.speedtest_download
            || self.download_test_ms != s.download_test_ms
            || self.http_server_enabled != s.http_server_enabled
            || self.close_to_tray != s.close_to_tray
            || self.exclude_keywords != s.exclude_keywords
            || self.failover_latency_ms != s.failover_latency_ms
            || self.speedtest_parallel_kernels != s.speedtest_parallel_kernels
            || self.speedtest_persistent_kernel != s.speedtest_persistent_kernel
            || self.speedtest_reuse_minutes != s.speedtest_reuse_minutes
            || self.speedtest_conditional_isolation != s.speedtest_conditional_isolation
            || self.speedtest_download_top_n != s.speedtest_download_top_n
            || self.speedtest_dedup_egress != s.speedtest_dedup_egress
            || self.speedtest_tcp_ping_only != s.speedtest_tcp_ping_only
            || self.speedtest_url != s.speedtest_url
            || self.bandwidth_guard != s.bandwidth_guard
            || self.bandwidth_min_kbps != s.bandwidth_min_kbps
            || self.speedtest_auto_refill != s.speedtest_auto_refill
            || self.auto_rearm_system_proxy != s.auto_rearm_system_proxy
            || self.auto_prepare_kernel != s.auto_prepare_kernel
            || self.launch_as_admin != s.launch_as_admin
            || self.launch_at_startup != s.launch_at_startup
            || self.speedtest_added_source != s.speedtest_added_source
            || self.ui_theme != s.ui_theme
            || self.app_icon_style != s.app_icon_style
            || self.ui_language != s.ui_language
            || (self.ui_scale - s.ui_scale).abs() > 0.001
            || self.ui_dark != s.ui_dark
            || self.insider_channel != s.insider_channel
            || self.window_size != s.window_size
            || self.console_tabs != s.console_tabs
            || self.dashboard_ui_mode != s.dashboard_ui_mode
            || self.ui_renderer != s.ui_renderer
    }

    /// 将当前编辑态转换为数据库持久化更新补丁；发布服务配置由独立保存路径维护，此处刻意保持 `None`。
    pub fn to_update_settings(&self, auto_failover: bool) -> UpdateSettings {
        UpdateSettings {
            auto_fetch_enabled: Some(self.auto_fetch),
            auto_fetch_interval_min: Some(self.interval_min),
            auto_speedtest_enabled: Some(self.auto_speed),
            speedtest_auto_refill: Some(self.speedtest_auto_refill),
            auto_rearm_system_proxy: Some(self.auto_rearm_system_proxy),
            auto_prepare_kernel: Some(self.auto_prepare_kernel),
            launch_as_admin: Some(self.launch_as_admin),
            launch_at_startup: Some(self.launch_at_startup),
            speedtest_added_source: Some(self.speedtest_added_source),
            fetch_concurrency: Some(self.fetch_concurrency.clamp(1, 8)),
            fetch_timeout_secs: Some(self.fetch_timeout_secs),
            speedtest_concurrency: Some(self.speedtest_concurrency),
            speedtest_timeout_ms: Some(self.timeout_ms),
            speedtest_download: Some(self.speedtest_download),
            download_test_ms: Some(self.download_test_ms),
            http_server_enabled: Some(self.http_server_enabled),
            close_to_tray: Some(self.close_to_tray),
            exclude_keywords: Some(self.exclude_keywords.clone()),
            failover_latency_ms: Some(self.failover_latency_ms.clamp(200, 15_000)),
            speedtest_parallel_kernels: Some(self.speedtest_parallel_kernels),
            speedtest_persistent_kernel: Some(self.speedtest_persistent_kernel),
            speedtest_reuse_minutes: Some(self.speedtest_reuse_minutes),
            speedtest_conditional_isolation: Some(self.speedtest_conditional_isolation),
            speedtest_download_top_n: Some(self.speedtest_download_top_n),
            speedtest_dedup_egress: Some(self.speedtest_dedup_egress),
            speedtest_tcp_ping_only: Some(self.speedtest_tcp_ping_only),
            speedtest_url: Some(self.speedtest_url.clone()),
            bandwidth_guard: Some(self.bandwidth_guard),
            bandwidth_min_kbps: Some(self.bandwidth_min_kbps),
            ui_theme: Some(self.ui_theme.clone()),
            app_icon_style: Some(self.app_icon_style.clone()),
            ui_language: Some(self.ui_language.clone()),
            ui_scale: Some(clamp_ui_scale(self.ui_scale)),
            ui_dark: Some(self.ui_dark),
            sidebar_expanded: Some(self.sidebar_expanded),
            insider_channel: Some(self.insider_channel),
            kernel_source: Some(self.kernel_source.clone()),
            firewall_auto_allow: Some(self.firewall_auto_allow),
            auto_failover: Some(auto_failover),
            publisher_api: None,
            publisher_token: None,
            gist_pages: None,
            gist_queries: None,
            window_size: Some(self.window_size.clone()),
            console_tabs: Some(self.console_tabs.clone()),
            dashboard_ui_mode: Some(self.dashboard_ui_mode.clone()),
            ui_renderer: Some(self.ui_renderer.clone()),
        }
    }
}

/// 判断指定控制台标签 ID 在逗号分隔列表（或 `"all"` / 空串）中是否可见。
pub fn is_panel_in_csv(tabs_csv: &str, panel_id: &str) -> bool {
    if tabs_csv == "all" || tabs_csv.trim().is_empty() {
        return true;
    }
    tabs_csv.split(',').any(|part| part.trim() == panel_id)
}

/// 切换控制台标签可见性，确保至少保留 1 个可见标签。
pub fn toggle_panel_in_csv(tabs_csv: &str, all_panel_ids: &[&str], panel_id: &str) -> String {
    let mut active: Vec<String> = if tabs_csv == "all" || tabs_csv.trim().is_empty() {
        all_panel_ids.iter().map(|id| (*id).to_string()).collect()
    } else {
        tabs_csv
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    };

    if let Some(idx) = active.iter().position(|x| x == panel_id) {
        if active.len() > 1 {
            active.remove(idx);
        }
    } else {
        active.push(panel_id.to_string());
    }

    active.join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_panel_csv_never_empties_last_tab() {
        let all = ["charts", "rules", "logs"];
        assert!(is_panel_in_csv("all", "rules"));
        assert!(is_panel_in_csv(" ", "charts"));

        let next = toggle_panel_in_csv("all", &all, "logs");
        assert_eq!(next, "charts,rules");
        let single = toggle_panel_in_csv(&next, &all, "rules");
        assert_eq!(single, "charts");
        let still_single = toggle_panel_in_csv(&single, &all, "charts");
        assert_eq!(still_single, "charts");
    }

    #[test]
    fn update_settings_clamps_bounds_and_keeps_publisher_untouched() {
        let mut edit = SettingsEditState::from_settings(&AppSettings::default());
        edit.fetch_concurrency = 99;
        edit.failover_latency_ms = 10;
        edit.ui_scale = 9.0;
        let upd = edit.to_update_settings(true);
        assert_eq!(upd.fetch_concurrency, Some(8));
        assert_eq!(upd.failover_latency_ms, Some(200));
        assert_eq!(upd.ui_scale, Some(clamp_ui_scale(9.0)));
        assert_eq!(upd.auto_failover, Some(true));
        assert!(upd.publisher_api.is_none());
        assert!(upd.publisher_token.is_none());
    }
}
