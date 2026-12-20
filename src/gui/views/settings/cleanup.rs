use crate::gui::icons::{icon_btn_square, icon_label, Icon};
use crate::gui::theme;
use crate::gui::widgets::{format_bytes, status_badge};
use crate::gui::VpnApp;
use eframe::egui::{self, RichText, Ui};
use std::path::{Path, PathBuf};

/// 可清理文件的业务分类
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CleanupCategory {
    /// 历史版本程序镜像与安装向导残留（.old / .bak / is-*.tmp）
    LegacyExe,
    /// 在线更新安装包暂存（data/updates/*.exe, *.deb, *.rpm 等）
    UpdateCache,
    /// 历史滚动旧日志与运行时临时文件（startup.log.1 等）
    LogAndTemp,
    /// 历史配置与数据备份（data/backups/*.yaml 等）
    Backups,
}

impl CleanupCategory {
    pub const ALL: [Self; 4] = [
        Self::LegacyExe,
        Self::UpdateCache,
        Self::LogAndTemp,
        Self::Backups,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::LegacyExe => "历史版本程序与安装残留",
            Self::UpdateCache => "在线更新安装包暂存",
            Self::LogAndTemp => "历史旧日志与运行临时文件",
            Self::Backups => "历史配置与数据快照",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::LegacyExe => "版本升级、热更新内核或覆盖安装时保留的旧版镜像（.old / .old2 / .bak / .backup）、残留内核压缩包（如 vpcore.zip）及向导临时文件（is-*.tmp），安全可清理。",
            Self::UpdateCache => "从 GitHub Releases 下载完成的应用安装包及版本缓存（.release-cache），更新完成后无需保留。",
            Self::LogAndTemp => "历史滚动旧日志、运行时临时交接文件与已退出的代理运行残留目录（run/proxy-*、run/validate-*），会自动跳过当前活跃会话。",
            Self::Backups => "本地生成的旧配置文件备份及数据快照，若已无需回退历史配置可安全清理。",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::LegacyExe => Icon::Shield,
            Self::UpdateCache => Icon::Package,
            Self::LogAndTemp => Icon::Info,
            Self::Backups => Icon::Clipboard,
        }
    }
}

/// 单个可清理项
#[derive(Debug, Clone)]
pub struct CleanupItem {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub category: CleanupCategory,
}

/// 清理状态机（保存在 VpnApp 中）
#[derive(Debug, Clone, Default)]
pub struct CleanupState {
    pub scanned: bool,
    pub items: Vec<CleanupItem>,
    pub last_cleaned_summary: Option<(usize, u64, std::time::Instant)>,
}

impl CleanupState {
    pub fn total_size(&self) -> u64 {
        self.items.iter().map(|i| i.size).sum()
    }

    pub fn total_count(&self) -> usize {
        self.items.len()
    }

    pub fn category_size(&self, cat: CleanupCategory) -> u64 {
        self.items
            .iter()
            .filter(|i| i.category == cat)
            .map(|i| i.size)
            .sum()
    }

    pub fn category_count(&self, cat: CleanupCategory) -> usize {
        self.items.iter().filter(|i| i.category == cat).count()
    }

    #[allow(dead_code)]
    pub fn category_items(&self, cat: CleanupCategory) -> Vec<&CleanupItem> {
        self.items.iter().filter(|i| i.category == cat).collect()
    }

    /// 扫描全系统可清理的历史文件与多余缓存，并显式跳过当前正在运行的代理工作目录
    pub fn scan_with_active(&mut self, active_work_root: Option<&Path>) {
        let mut found = Vec::new();
        let current_exe = std::env::current_exe().ok();

        // 1. 扫描程序目录下的旧版本程序与安装向导临时文件、旧日志
        if let Some(ref cur_exe) = current_exe {
            if let Some(exe_dir) = cur_exe.parent() {
                scan_exe_dir(exe_dir, cur_exe, &mut found);
            }
        }

        // 2. 扫描 updates 更新包暂存目录
        let update_dir = crate::app_update::installer_cache_dir();
        scan_directory_all(&update_dir, CleanupCategory::UpdateCache, &mut found);

        // 如果程序根目录下也有 updates 目录且与 data/updates 不同，一并扫描
        if let Some(ref cur_exe) = current_exe {
            if let Some(exe_dir) = cur_exe.parent() {
                let updates_in_exe = exe_dir.join("updates");
                if updates_in_exe != update_dir && updates_in_exe.is_dir() {
                    scan_directory_all(&updates_in_exe, CleanupCategory::UpdateCache, &mut found);
                }
            }
        }

        // 3. 扫描 data/run 下的运行时临时残留与僵尸 proxy-* 目录
        let data_run = crate::data_root().join("run");
        if data_run.is_dir() {
            scan_run_temp(&data_run, active_work_root, &mut found);
        }

        // 4. 扫描 data/backups 下的历史备份
        let backups_dir = crate::data_root().join("backups");
        if backups_dir.is_dir() {
            scan_backups_dir(&backups_dir, &mut found);
        }

        // 5. 扫描 data/kernels 下的历史内核备份或缓存
        let kernels_dir = crate::kernel::managed_kernel_root();
        if kernels_dir.is_dir() {
            scan_kernel_caches(&kernels_dir, &mut found);
        }

        // 按大小降序排序，最占空间的排在前面
        found.sort_by_key(|s| std::cmp::Reverse(s.size));

        self.items = found;
        self.scanned = true;
    }

    pub fn clean_all_with_active(&mut self, active_work_root: Option<&Path>) -> (usize, u64) {
        let to_remove: Vec<PathBuf> = self.items.iter().map(|i| i.path.clone()).collect();
        let (count, freed) = remove_targets(&to_remove);
        self.scan_with_active(active_work_root);
        self.last_cleaned_summary = Some((count, freed, std::time::Instant::now()));
        (count, freed)
    }

    pub fn clean_category_with_active(
        &mut self,
        cat: CleanupCategory,
        active_work_root: Option<&Path>,
    ) -> (usize, u64) {
        let to_remove: Vec<PathBuf> = self
            .items
            .iter()
            .filter(|i| i.category == cat)
            .map(|i| i.path.clone())
            .collect();
        let (count, freed) = remove_targets(&to_remove);
        self.scan_with_active(active_work_root);
        self.last_cleaned_summary = Some((count, freed, std::time::Instant::now()));
        (count, freed)
    }

    pub fn clean_single_with_active(
        &mut self,
        path: &Path,
        active_work_root: Option<&Path>,
    ) -> bool {
        let (count, freed) = remove_targets(&[path.to_path_buf()]);
        self.scan_with_active(active_work_root);
        if count > 0 {
            self.last_cleaned_summary = Some((count, freed, std::time::Instant::now()));
            true
        } else {
            false
        }
    }
}

/// 扫描程序所在目录（识别 .old, .bak, is-*.tmp, 滚动日志等）
fn scan_exe_dir(exe_dir: &Path, current_exe: &Path, found: &mut Vec<CleanupItem>) {
    let Ok(entries) = std::fs::read_dir(exe_dir) else {
        return;
    };
    let current_exe_canon = current_exe.canonicalize().ok();

    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Ok(canon) = path.canonicalize() {
                if Some(&canon) == current_exe_canon.as_ref() {
                    continue; // 严禁触碰正在运行的自身二进制！
                }
            }

            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            let name_lower = file_name.to_ascii_lowercase();

            // 1. 历史执行文件镜像与 Inno Setup 临时文件
            let is_legacy_exe = name_lower.ends_with(".old")
                || name_lower.ends_with(".bak")
                || name_lower.ends_with(".old.exe")
                || name_lower.ends_with(".exe.old")
                || (name_lower.starts_with("is-") && name_lower.ends_with(".tmp"))
                || (name_lower.starts_with("vproxy") && name_lower.contains(".old"))
                || (name_lower.starts_with("vproxy") && name_lower.contains(".bak"));

            if is_legacy_exe {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                found.push(CleanupItem {
                    path,
                    name: file_name,
                    size,
                    category: CleanupCategory::LegacyExe,
                });
                continue;
            }

            // 2. 历史滚动日志与临时安装日志
            let is_legacy_log = name_lower.starts_with("startup.log.")
                || name_lower == "err-install.log"
                || name_lower == "out-install.log"
                || name_lower == "err.log"
                || name_lower == "out.log"
                || (name_lower.ends_with(".tmp") && !name_lower.starts_with("is-"));

            if is_legacy_log {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                found.push(CleanupItem {
                    path,
                    name: file_name,
                    size,
                    category: CleanupCategory::LogAndTemp,
                });
            }
        }
    }
}

/// 扫描指定目录下的全部文件
fn scan_directory_all(dir: &Path, category: CleanupCategory, found: &mut Vec<CleanupItem>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            found.push(CleanupItem {
                path,
                name: file_name,
                size,
                category,
            });
        }
    }
}

/// 扫描 data/run 下的临时文件与已退出的代理运行残留目录（跳过活跃实例）
fn scan_run_temp(run_dir: &Path, active_work_root: Option<&Path>, found: &mut Vec<CleanupItem>) {
    let Ok(entries) = std::fs::read_dir(run_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let name_lower = file_name.to_ascii_lowercase();
        if path.is_file() {
            let is_elevated_handoff =
                name_lower.starts_with("vproxy-elevated-") && name_lower.ends_with(".json");
            let elevated_is_recent = is_elevated_handoff
                && entry
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age.as_secs() < 60);
            if elevated_is_recent {
                continue;
            }
            if crate::proxy::manager::is_stale_run_file_name(&name_lower) {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                found.push(CleanupItem {
                    path: path.clone(),
                    name: format!("run/{file_name}"),
                    size,
                    category: CleanupCategory::LogAndTemp,
                });
            }
        } else if path.is_dir()
            && crate::proxy::manager::is_stale_run_dir_name(&name_lower)
            && !crate::proxy::manager::is_run_dir_busy(&path, active_work_root)
        {
            let size = calculate_dir_size(&path);
            found.push(CleanupItem {
                path: path.clone(),
                name: format!("run/{file_name} [运行残留]"),
                size,
                category: CleanupCategory::LogAndTemp,
            });
        }
    }
}

/// 扫描 data/backups 下的历史备份
fn scan_backups_dir(backups_dir: &Path, found: &mut Vec<CleanupItem>) {
    let Ok(entries) = std::fs::read_dir(backups_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();

        if path.is_file() {
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            found.push(CleanupItem {
                path,
                name: format!("backups/{file_name}"),
                size,
                category: CleanupCategory::Backups,
            });
        } else if path.is_dir() {
            // 目录类型备份（计算整个子目录总大小）
            let dir_size = calculate_dir_size(&path);
            found.push(CleanupItem {
                path,
                name: format!("backups/{file_name} [文件夹]"),
                size: dir_size,
                category: CleanupCategory::Backups,
            });
        }
    }
}

fn is_kernel_archive_name(name_lower: &str) -> bool {
    name_lower.ends_with(".zip")
        || name_lower.ends_with(".tar.gz")
        || name_lower.ends_with(".tgz")
        || name_lower.ends_with(".gz")
}

fn is_kernel_temp_download(name_lower: &str) -> bool {
    name_lower.ends_with(".tmp")
        || name_lower.ends_with(".part")
        || name_lower.ends_with(".download")
}

fn is_kernel_backup_name(name_lower: &str) -> bool {
    if name_lower.ends_with(".bak")
        || name_lower.ends_with(".old")
        || name_lower.ends_with(".backup")
    {
        return true;
    }
    if let Some((_, suffix)) = name_lower.rsplit_once(".old") {
        return !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

/// 扫描 data/kernels 下的缓存、热更新旧镜像（.backup / .old2 / .bak）与下载压缩包
fn scan_kernel_caches(kernels_dir: &Path, found: &mut Vec<CleanupItem>) {
    let release_cache = kernels_dir.join(".release-cache");
    if release_cache.is_dir() {
        let dir_size = calculate_dir_size(&release_cache);
        if dir_size > 0 {
            found.push(CleanupItem {
                path: release_cache,
                name: "kernels/.release-cache [下载缓存]".to_string(),
                size: dir_size,
                category: CleanupCategory::UpdateCache,
            });
        }
    }

    // 扫描顶层残留内核压缩包（如 vpcore.zip）及每个内核子目录下的 .bak / .old / .backup / .old2
    if let Ok(entries) = std::fs::read_dir(kernels_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let dir_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            let dir_lower = dir_name.to_ascii_lowercase();
            if path.is_file() {
                if is_kernel_archive_name(&dir_lower) || is_kernel_backup_name(&dir_lower) {
                    let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                    found.push(CleanupItem {
                        path,
                        name: format!("kernels/{dir_name}"),
                        size,
                        category: CleanupCategory::LegacyExe,
                    });
                } else if is_kernel_temp_download(&dir_lower) {
                    let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                    found.push(CleanupItem {
                        path,
                        name: format!("kernels/{dir_name}"),
                        size,
                        category: CleanupCategory::LogAndTemp,
                    });
                }
            } else if path.is_dir() {
                if let Ok(sub_entries) = std::fs::read_dir(&path) {
                    for sub in sub_entries.flatten() {
                        let sub_path = sub.path();
                        if sub_path.is_file() {
                            let name = sub_path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or_default()
                                .to_string();
                            let name_lower = name.to_ascii_lowercase();
                            if is_kernel_backup_name(&name_lower)
                                || is_kernel_archive_name(&name_lower)
                            {
                                let size = sub.metadata().map(|m| m.len()).unwrap_or(0);
                                found.push(CleanupItem {
                                    path: sub_path,
                                    name: format!("kernels/{dir_name}/{name}"),
                                    size,
                                    category: CleanupCategory::LegacyExe,
                                });
                            } else if is_kernel_temp_download(&name_lower) {
                                let size = sub.metadata().map(|m| m.len()).unwrap_or(0);
                                found.push(CleanupItem {
                                    path: sub_path,
                                    name: format!("kernels/{dir_name}/{name}"),
                                    size,
                                    category: CleanupCategory::LogAndTemp,
                                });
                            }
                        }
                    }
                }
            }
        }
    }
}

/// 递归计算目录总大小
fn calculate_dir_size(dir: &Path) -> u64 {
    let mut total = 0;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                total += entry.metadata().map(|m| m.len()).unwrap_or(0);
            } else if p.is_dir() {
                total += calculate_dir_size(&p);
            }
        }
    }
    total
}

/// 安全删除目标文件/目录，返回成功清理数与释放字节数
fn remove_targets(paths: &[PathBuf]) -> (usize, u64) {
    let mut count = 0;
    let mut freed = 0;

    for path in paths {
        if path.is_file() {
            let size = path.metadata().map(|m| m.len()).unwrap_or(0);
            if std::fs::remove_file(path).is_ok() {
                count += 1;
                freed += size;
            }
        } else if path.is_dir() {
            let size = calculate_dir_size(path);
            if std::fs::remove_dir_all(path).is_ok() {
                count += 1;
                freed += size;
            }
        }
    }

    (count, freed)
}

impl VpnApp {
    /// 渲染「系统设置」中的「清理」Tab
    pub(crate) fn ui_settings_cleanup(&mut self, ui: &mut Ui) {
        // 首次打开自动执行一次全量扫描
        if !self.cleanup_state.scanned {
            let active_work_root = self.rt.block_on(self.proxy_manager.current_work_root());
            self.cleanup_state
                .scan_with_active(active_work_root.as_deref());
        }

        let total_size = self.cleanup_state.total_size();
        let total_count = self.cleanup_state.total_count();

        let summary_hint = if let Some((cnt, bytes, at)) = self.cleanup_state.last_cleaned_summary {
            if at.elapsed().as_secs() < 30 {
                format!("本次已清理 {cnt} 项，释放 {}", format_bytes(bytes))
            } else if total_count > 0 {
                format!("{total_count} 项可清理，共 {}", format_bytes(total_size))
            } else {
                "工作目录整洁，暂无可清理残留".into()
            }
        } else if total_count > 0 {
            format!("{total_count} 项可清理，共 {}", format_bytes(total_size))
        } else {
            "工作目录整洁，暂无可清理残留".into()
        };

        super::settings_group(ui, "存储清理", None, |ui| {
            super::settings_row(
                ui,
                "cleanup_overview",
                "历史备份与临时缓存",
                Some(&summary_hint),
                |ui| {
                    if total_count > 0 {
                        let clean_resp = egui::Frame::NONE
                            .fill(theme::primary_btn())
                            .corner_radius(egui::CornerRadius::same(theme::RADIUS_BTN))
                            .inner_margin(egui::Margin::symmetric(
                                theme::PAD_COMPACT_X,
                                theme::PAD_PILL_Y + 1,
                            ))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("全部清理")
                                        .size(theme::TEXT_CAPTION)
                                        .strong()
                                        .color(theme::on_primary()),
                                );
                            })
                            .response
                            .interact(egui::Sense::click())
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("安全清理旧程序镜像、更新包与临时缓存");
                        if clean_resp.clicked() {
                            let active_work_root =
                                self.rt.block_on(self.proxy_manager.current_work_root());
                            let (cnt, bytes) = self
                                .cleanup_state
                                .clean_all_with_active(active_work_root.as_deref());
                            self.status = format!(
                                "清理完成：成功删除 {cnt} 个历史文件，释放了 {}",
                                format_bytes(bytes)
                            );
                        }
                    }
                    if ui
                        .add(icon_btn_square(Icon::Sync, 12.0))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text("重新扫描可清理文件")
                        .clicked()
                    {
                        let active_work_root =
                            self.rt.block_on(self.proxy_manager.current_work_root());
                        self.cleanup_state
                            .scan_with_active(active_work_root.as_deref());
                    }
                },
            );
        });

        super::settings_group(
            ui,
            "分类明细",
            Some("悬停分类名可查看清理范围"),
            |ui| {
                for (idx, category) in CleanupCategory::ALL.into_iter().enumerate() {
                    if idx > 0 {
                        super::settings_divider(ui);
                    }
                    let cat_count = self.cleanup_state.category_count(category);
                    let cat_size = self.cleanup_state.category_size(category);
                    let items: Vec<CleanupItem> = self
                        .cleanup_state
                        .items
                        .iter()
                        .filter(|i| i.category == category)
                        .cloned()
                        .collect();

                    let mut clean_category_clicked = false;
                    let mut delete_target = None;

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        icon_label(ui, category.icon(), 15.0, theme::accent());
                        let title_resp =
                            ui.label(RichText::new(category.title()).size(theme::TEXT_BODY));
                        title_resp.on_hover_text(category.description());
                        if cat_count > 0 {
                            status_badge(
                                ui,
                                &format!("{cat_count} 项 · {}", format_bytes(cat_size)),
                                theme::warning(),
                            );
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if cat_count > 0 {
                                if ui
                                    .link(
                                        RichText::new("清理")
                                            .size(theme::TEXT_CAPTION)
                                            .strong()
                                            .color(theme::accent_strong()),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text(format!(
                                        "清理「{}」全部 {cat_count} 项",
                                        category.title()
                                    ))
                                    .clicked()
                                {
                                    clean_category_clicked = true;
                                }
                            } else {
                                ui.label(
                                    RichText::new("暂无残留")
                                        .size(theme::TEXT_CAPTION)
                                        .color(theme::muted()),
                                );
                            }
                        });
                    });

                    if !items.is_empty() {
                        ui.add_space(4.0);
                        egui::CollapsingHeader::new(
                            RichText::new(format!("查看 {cat_count} 个文件明细"))
                                .small()
                                .color(theme::muted()),
                        )
                        .id_salt(("cleanup_cat_items", idx))
                        .default_open(false)
                        .show(ui, |ui| {
                            for item in &items {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(&item.name)
                                            .monospace()
                                            .size(theme::TEXT_CAPTION)
                                            .color(theme::text_primary()),
                                    );
                                    ui.label(
                                        RichText::new(format_bytes(item.size))
                                            .size(theme::TEXT_CAPTION)
                                            .color(theme::muted()),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui
                                                .link(
                                                    RichText::new("删除")
                                                        .small()
                                                        .color(theme::danger()),
                                                )
                                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .on_hover_text(item.path.display().to_string())
                                                .clicked()
                                            {
                                                delete_target = Some(item.path.clone());
                                            }
                                            if let Some(parent) = item.path.parent() {
                                                if ui
                                                    .link(
                                                        RichText::new("定位")
                                                            .small()
                                                            .color(theme::muted()),
                                                    )
                                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                    .clicked()
                                                {
                                                    let _ = crate::platform::shell_open(parent);
                                                }
                                            }
                                        },
                                    );
                                });
                            }
                        });
                    }
                    ui.add_space(6.0);

                    if clean_category_clicked {
                        let active_work_root =
                            self.rt.block_on(self.proxy_manager.current_work_root());
                        let (cnt, bytes) = self
                            .cleanup_state
                            .clean_category_with_active(category, active_work_root.as_deref());
                        self.status = format!(
                            "已清理 {} 项「{}」，释放了 {}",
                            cnt,
                            category.title(),
                            format_bytes(bytes)
                        );
                    }
                    if let Some(target) = delete_target {
                        let active_work_root =
                            self.rt.block_on(self.proxy_manager.current_work_root());
                        if self
                            .cleanup_state
                            .clean_single_with_active(&target, active_work_root.as_deref())
                        {
                            self.status = format!("已删除：{}", target.display());
                        }
                    }
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_bytes_display_ranges() {
        assert_eq!(format_bytes(500), "500 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1024 * 1024 * 5), "5.0 MB");
        assert_eq!(format_bytes(1024 * 1024 * 1024 * 2), "2.00 GB");
    }

    #[test]
    fn scan_exe_dir_protects_current_and_catches_old() {
        let test_dir =
            std::env::temp_dir().join(format!("vpn_cleanup_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&test_dir);

        let current_exe = test_dir.join("vproxy.exe");
        std::fs::write(&current_exe, b"live_executable_bytes").unwrap();

        let old_exe = test_dir.join("vproxy.exe.old");
        std::fs::write(&old_exe, b"old_backup_bytes").unwrap();

        let tmp_installer = test_dir.join("is-12345.tmp");
        std::fs::write(&tmp_installer, b"installer_tmp").unwrap();

        let rotated_log = test_dir.join("startup.log.1");
        std::fs::write(&rotated_log, b"old_log_content").unwrap();

        let live_log = test_dir.join("startup.log");
        std::fs::write(&live_log, b"active_live_log").unwrap();

        let mut found = Vec::new();
        scan_exe_dir(&test_dir, &current_exe, &mut found);

        // 验证当前主程序和活跃主日志绝对未被判定为待清理
        assert!(
            !found.iter().any(|i| i.path == current_exe),
            "当前运行的 exe 绝不能被扫描进入清理列表"
        );
        assert!(
            !found.iter().any(|i| i.path == live_log),
            "活跃的当前 startup.log 绝不能被扫描进入清理列表"
        );

        // 验证旧文件全部被扫描到
        assert!(
            found.iter().any(|i| i.path == old_exe),
            "历史程序镜像 .old 应当被识别"
        );
        assert!(
            found.iter().any(|i| i.path == tmp_installer),
            "安装程序临时文件 is-*.tmp 应当被识别"
        );
        assert!(
            found.iter().any(|i| i.path == rotated_log),
            "已轮转的历史日志 *.log.1 应当被识别"
        );

        // 验证删除执行
        let to_remove: Vec<PathBuf> = found.iter().map(|i| i.path.clone()).collect();
        let (cnt, freed) = remove_targets(&to_remove);
        assert_eq!(cnt, 3);
        assert!(freed > 0);

        assert!(!old_exe.exists());
        assert!(!tmp_installer.exists());
        assert!(!rotated_log.exists());
        assert!(current_exe.exists());
        assert!(live_log.exists());

        let _ = std::fs::remove_dir_all(&test_dir);
    }

    #[test]
    fn scan_run_temp_catches_stale_proxy_dirs_and_protects_active() {
        let run_dir = std::env::temp_dir().join(format!(
            "vpn_cleanup_run_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let active_dir = run_dir.join("proxy-active");
        let live_other = run_dir.join("proxy-other-live");
        let stale_proxy = run_dir.join("proxy-stale");
        let stale_val = run_dir.join("val-sing-box-stale");
        let stale_validate = run_dir.join("validate-vpcore-stale");
        std::fs::create_dir_all(&active_dir).unwrap();
        std::fs::create_dir_all(&live_other).unwrap();
        std::fs::create_dir_all(&stale_proxy).unwrap();
        std::fs::create_dir_all(&stale_val).unwrap();
        std::fs::create_dir_all(&stale_validate).unwrap();

        std::fs::write(
            live_other.join(".owner.pid"),
            std::process::id().to_string(),
        )
        .unwrap();
        std::fs::write(stale_proxy.join(".owner.pid"), "99999999").unwrap();
        std::fs::write(stale_proxy.join("vpcore.log"), vec![b'x'; 2048]).unwrap();
        std::fs::write(stale_val.join("config.json"), b"{}").unwrap();
        std::fs::write(stale_validate.join("config.yaml"), b"{}").unwrap();
        let dns_guard = run_dir.join("dns-guard.json");
        std::fs::write(&dns_guard, b"{}").unwrap();

        let mut found = Vec::new();
        scan_run_temp(&run_dir, Some(&active_dir), &mut found);

        assert!(!found.iter().any(|i| i.path == active_dir));
        assert!(!found.iter().any(|i| i.path == live_other));
        assert!(!found.iter().any(|i| i.path == dns_guard));
        assert!(found
            .iter()
            .any(|i| i.path == stale_proxy && i.category == CleanupCategory::LogAndTemp));
        assert!(found
            .iter()
            .any(|i| i.path == stale_val && i.category == CleanupCategory::LogAndTemp));
        assert!(found
            .iter()
            .any(|i| i.path == stale_validate && i.category == CleanupCategory::LogAndTemp));

        let _ = std::fs::remove_dir_all(&run_dir);
    }

    #[test]
    fn scan_kernel_caches_catches_backup_old2_and_zip_archives() {
        let kernels_dir = std::env::temp_dir().join(format!(
            "vpn_cleanup_kernels_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let vpcore_dir = kernels_dir.join("vpcore");
        let sb_dir = kernels_dir.join("sing-box");
        std::fs::create_dir_all(&vpcore_dir).unwrap();
        std::fs::create_dir_all(&sb_dir).unwrap();

        let active_exe = vpcore_dir.join("vpcore.exe");
        let backup_exe = sb_dir.join("sing-box.exe.backup");
        let old2_exe = vpcore_dir.join("vpcore.exe.old2");
        let zip_pkg = kernels_dir.join("vpcore.zip");
        std::fs::write(&active_exe, b"live").unwrap();
        std::fs::write(&backup_exe, b"backup").unwrap();
        std::fs::write(&old2_exe, b"old2").unwrap();
        std::fs::write(&zip_pkg, b"zipbytes").unwrap();

        let mut found = Vec::new();
        scan_kernel_caches(&kernels_dir, &mut found);

        assert!(!found.iter().any(|i| i.path == active_exe));
        assert!(found
            .iter()
            .any(|i| i.path == backup_exe && i.category == CleanupCategory::LegacyExe));
        assert!(found
            .iter()
            .any(|i| i.path == old2_exe && i.category == CleanupCategory::LegacyExe));
        assert!(found
            .iter()
            .any(|i| i.path == zip_pkg && i.category == CleanupCategory::LegacyExe));

        let _ = std::fs::remove_dir_all(&kernels_dir);
    }
}
