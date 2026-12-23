use super::*;

impl VpnApp {
    pub(crate) fn open_create_form(&mut self) {
        self.editing_id = None;
        self.form_name.clear();
        self.form_url.clear();
        self.form_enabled = true;
        self.form_remark.clear();
        self.form_user_agent = "clash.meta".to_string();
        self.source_form_error = None;
        self.show_source_form = true;
    }

    pub(crate) fn open_edit_form(&mut self, source: &Source) {
        self.editing_id = Some(source.id.clone());
        self.form_name = source.name.clone();
        self.form_url = source.url_template.clone();
        self.form_enabled = source.enabled;
        self.form_remark = source.remark.clone().unwrap_or_default();
        self.form_user_agent = source
            .user_agent
            .clone()
            .unwrap_or_else(|| "clash.meta".to_string());
        self.source_form_error = None;
        self.show_source_form = true;
    }

    /// 打开系统原生文件选择对话框选取本地配置文件（用于新建/编辑订阅源）
    pub(crate) fn pick_local_file_for_source(&self) {
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let file = rfd::AsyncFileDialog::new()
                .set_title("选择本地订阅或配置文件")
                .add_filter(
                    "配置文件 (*.yaml, *.yml, *.txt, *.json, *.conf)",
                    &["yaml", "yml", "txt", "json", "conf"],
                )
                .add_filter("全部文件 (*.*)", &["*"])
                .pick_file()
                .await;
            if let Some(handle) = file {
                let path = handle.path().to_string_lossy().to_string();
                let _ = tx.send(BgMsg::LocalFileSelectedForSource(path));
            }
        });
    }

    /// 打开系统原生文件选择对话框选取本地 YAML 文件（用于节点池导入）
    pub(crate) fn pick_local_file_for_node_import(&self) {
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let file = rfd::AsyncFileDialog::new()
                .set_title("选择本地配置文件 (YAML / WireGuard .conf)")
                .add_filter("配置文件 (*.yaml, *.yml, *.conf)", &["yaml", "yml", "conf"])
                .add_filter("全部文件 (*.*)", &["*"])
                .pick_file()
                .await;
            if let Some(handle) = file {
                let path = handle.path().to_string_lossy().to_string();
                let _ = tx.send(BgMsg::LocalFileSelectedForNodeImport(path));
            }
        });
    }

    pub(crate) fn save_source_form(&mut self) {
        if self.busy {
            self.status = "有操作正在执行，请稍后再试".into();
            return;
        }
        let is_ungrouped = self.editing_id.as_deref() == Some(crate::db::UNGROUPED_SOURCE_ID);
        if self.form_name.trim().is_empty() {
            // 错误必须落在弹窗里：底部状态栏被弹窗挡着，用户只看到「保存没反应」。
            self.source_form_error = Some("名称不能为空，请填写后再保存".into());
            self.status = "名称不能为空".into();
            return;
        }
        if !is_ungrouped && self.form_url.trim().is_empty() {
            self.source_form_error = Some("订阅链接或本地文件路径不能为空，请填写后再保存".into());
            self.status = "订阅链接或本地文件路径不能为空".into();
            return;
        }
        self.source_form_error = None;
        let db = self.db.clone();
        let tx = self.tx.clone();
        let editing = self.editing_id.clone();
        let name = self.form_name.trim().to_string();
        let url = if is_ungrouped && self.form_url.trim().is_empty() {
            "local://ungrouped".to_string()
        } else {
            self.form_url.trim().to_string()
        };
        let enabled = self.form_enabled;
        let remark = nonempty_opt(&self.form_remark);
        let user_agent = nonempty_opt(&self.form_user_agent);
        self.busy = true;
        self.show_source_form = false;
        self.rt.spawn(async move {
            let res = if let Some(id) = editing {
                db.update_source(
                    &id,
                    UpdateSource {
                        name: Some(name),
                        url_template: Some(url),
                        enabled: Some(enabled),
                        remark,
                        push_disabled: None,
                        user_agent: Some(user_agent.unwrap_or_default()),
                    },
                )
                .await
                .map(|_| "订阅源已更新".into())
                .map_err(|e| e.to_string())
            } else {
                db.create_source(CreateSource {
                    name,
                    url_template: url,
                    enabled,
                    remark,
                    user_agent,
                })
                .await
                .map(|source| {
                    // 新增才串这条链（改现有源不重测）。开关在接收端判。
                    let _ = tx.send(BgMsg::SourceAdded(source.id, source.name));
                    "订阅源已创建".to_string()
                })
                .map_err(|e| e.to_string())
            };
            if res.is_ok() {
                crate::config_file::spawn_sync_from_db(db);
            }
            let _ = tx.send(BgMsg::OpDone {
                result: res,
                unlock: true,
            });
        });
    }

    /// 一键接入 OpenRung 官方中继代理服务（https://github.com/openrung/openrung）
    pub(crate) fn add_openrung_source(&mut self) {
        let openrung_url = "https://broker.openrung.org/api/v1/relays";
        let openrung_name = "OpenRung 专属节点服务";
        if let Some(existing) = self.sources.iter().find(|s| s.url_template == openrung_url) {
            let id = existing.id.clone();
            self.status = format!("OpenRung 专用节点源已存在：{}，正在刷新...", existing.name);
            self.fetch_one(id);
            return;
        }

        let db = self.db.clone();
        let tx = self.tx.clone();
        self.busy = true;
        self.status = "正在添加 OpenRung 官方节点服务...".into();
        self.rt.spawn(async move {
            let res = match db
                .create_source(crate::models::CreateSource {
                    name: openrung_name.into(),
                    url_template: openrung_url.into(),
                    enabled: true,
                    remark: Some("OpenRung Relay Network 官方中继 (VLESS+REALITY+Vision)".into()),
                    user_agent: None,
                })
                .await
            {
                Ok(source) => {
                    let _ = tx.send(BgMsg::SourceAdded(source.id, source.name));
                    Ok("成功添加 OpenRung 官方节点源，正在拉取并测速...".into())
                }
                Err(e) => Err(e.to_string()),
            };
            if res.is_ok() {
                crate::config_file::spawn_sync_from_db(db);
            }
            let _ = tx.send(BgMsg::OpDone {
                result: res,
                unlock: true,
            });
        });
    }

    pub(crate) fn fetch_warp_masque_native(&mut self) {
        let warp_url = "warp://native";
        let warp_name = "Cloudflare WARP (MASQUE) 原生节点";
        let db = self.db.clone();
        let tx = self.tx.clone();
        let proxy_url = self.subscription_proxy_url();
        self.busy = true;
        self.status = "正在向 Cloudflare 原生注册并获取 57 个 WARP MASQUE 节点...".into();

        self.rt.spawn(async move {
            let existing_id = match db.list_sources().await {
                Ok(sources) => sources
                    .into_iter()
                    .find(|s| s.url_template == warp_url)
                    .map(|s| s.id),
                Err(_) => None,
            };

            let source_id = if let Some(id) = existing_id {
                id
            } else {
                match db
                    .create_source(crate::models::CreateSource {
                        name: warp_name.into(),
                        url_template: warp_url.into(),
                        enabled: true,
                        remark: Some(
                            "Cloudflare WARP 官方原生 MASQUE 节点池（免第三方仓库）".into(),
                        ),
                        user_agent: None,
                    })
                    .await
                {
                    Ok(source) => source.id,
                    Err(e) => {
                        let _ = tx.send(BgMsg::OpDone {
                            result: Err(format!("创建 WARP 专属源失败: {e}")),
                            unlock: true,
                        });
                        return;
                    }
                }
            };

            let nodes_res =
                match crate::parser::warp_masque::register_warp_masque_native_for_source(
                    None,
                    Some(&source_id),
                )
                .await
                {
                    Ok(nodes) => Ok(nodes),
                    Err(err) => {
                        if let Some(ref proxy) = proxy_url {
                            crate::parser::warp_masque::register_warp_masque_native_for_source(
                                Some(proxy),
                                Some(&source_id),
                            )
                            .await
                        } else {
                            Err(err)
                        }
                    }
                };

            let res = match nodes_res {
                Ok(nodes) => {
                    let count = nodes.len();
                    match db.replace_source_nodes(&source_id, &nodes).await {
                        Ok(_) => {
                            let _ = db.mark_source_fetched(&source_id, "ok", count as i64).await;
                            Ok(format!(
                                "🎉 成功原生获取 {} 个 Cloudflare WARP MASQUE 节点！",
                                count
                            ))
                        }
                        Err(e) => Err(format!("保存 WARP 节点失败: {e}")),
                    }
                }
                Err(e) => Err(format!(
                    "WARP 原生注册失败（若海外网络直连受阻，可开启代理后重试）: {e}"
                )),
            };

            if res.is_ok() {
                crate::config_file::spawn_sync_from_db(db);
            }
            let _ = tx.send(BgMsg::OpDone {
                result: res,
                unlock: true,
            });
        });
    }

    /// 粘进来的一律走这里：识别 → 认出来就建源，后面那条"拉取 → 只测这一源"的链复用
    /// `save_source_form`（和手工新增同一条路，不另开一份）。文本由调用方给 ——
    /// 事件本身就是 egui-winit 读过剪贴板才发出来的，这里不再自己开一次剪贴板。
    pub(crate) fn apply_pasted_text(&mut self, text: &str) {
        if text.trim().is_empty() {
            self.status = "剪贴板里没有文本".into();
            return;
        }
        let existing = self
            .sources
            .iter()
            .map(|source| (source.name.clone(), source.url_template.clone()))
            .collect::<Vec<_>>();
        let text = text.to_string();
        let auto_test = self.settings.speedtest_added_source;
        let tx = self.tx.clone();
        self.status = "正在识别剪贴板内容...".into();
        self.rt.spawn(async move {
            let intake =
                tokio::task::spawn_blocking(move || paste::intake(&text, &existing, auto_test))
                    .await
                    .unwrap_or(None);
            let _ = tx.send(BgMsg::PasteIntakeDone(intake));
        });
    }

    pub(crate) fn delete_source(&mut self, id: String) {
        let selected_from_this_source = self
            .selected_proxy_node_snapshot
            .as_ref()
            .and_then(|s| s.source_id.as_deref())
            == Some(id.as_str())
            || self
                .proxy_config
                .selected_node_snapshot
                .as_ref()
                .and_then(|s| s.source_id.as_deref())
                == Some(id.as_str());
        if selected_from_this_source {
            self.selected_proxy_node_id = None;
            self.selected_proxy_node_name = None;
            self.selected_proxy_node_snapshot = None;
            self.proxy_config.selected_node_id = None;
            self.proxy_config.selected_node_name = None;
            self.proxy_config.selected_node_snapshot = None;
        }
        if self.group_drawer_source.as_deref() == Some(id.as_str()) {
            self.group_drawer_source = None;
            self.invalidate_group_drawer_nodes();
        }
        let db = self.db.clone();
        let tx = self.tx.clone();
        let manager = self.proxy_manager.clone();
        self.status = "正在删除订阅源...".into();
        self.rt.spawn(async move {
            let res = db
                .delete_source(&id)
                .await
                .map(|ok| {
                    if ok {
                        "订阅源及其关联节点已删除".into()
                    } else {
                        "订阅源不存在".into()
                    }
                })
                .map_err(|e| e.to_string());
            if res.is_ok() {
                let _save = manager.lock_configuration_save().await;
                let _ = db.clear_selected_node_if(Some(&id), None).await;
                crate::config_file::spawn_sync_from_db(db);
            }
            let _ = tx.send(BgMsg::OpDone {
                result: res,
                unlock: false,
            });
        });
    }

    pub(crate) fn is_plugin_installed(&self, id: &str) -> bool {
        self.installed_plugins.contains(id)
    }

    pub(crate) fn install_plugin(&mut self, id: &str) {
        self.installed_plugins.insert(id.to_string());
        if let Err(e) = crate::plugin::save_installed_plugins(&self.installed_plugins) {
            tracing::warn!(error = %e, "保存已安装插件失败");
        }
        if id == "gist" {
            self.add_gist_source();
        }
        self.status = format!("插件「{id}」安装完成，已同步添加至订阅源！");
    }

    pub(crate) fn uninstall_plugin(&mut self, id: &str) {
        self.installed_plugins.remove(id);
        if let Err(e) = crate::plugin::save_installed_plugins(&self.installed_plugins) {
            tracing::warn!(error = %e, "保存已安装插件失败");
        }
        if id == "gist" {
            if let Some(src) = self
                .sources
                .iter()
                .find(|s| s.url_template == "gist://discover")
            {
                let sid = src.id.clone();
                self.delete_source(sid);
            }
        }
        self.status = format!("插件「{id}」已卸载并移除关联订阅源。");
    }

    pub(crate) fn add_gist_source(&mut self) {
        let gist_url = "gist://discover";
        let gist_name = "GitHub Gist 发现";
        if let Some(existing) = self.sources.iter().find(|s| s.url_template == gist_url) {
            let id = existing.id.clone();
            self.status = format!("Gist 节点源已存在：{}，正在刷新...", existing.name);
            self.fetch_one(id);
            return;
        }

        let db = self.db.clone();
        let tx = self.tx.clone();
        self.busy = true;
        self.status = "正在添加 GitHub Gist 节点发现源...".into();
        self.rt.spawn(async move {
            let res = match db
                .create_source(crate::models::CreateSource {
                    name: gist_name.into(),
                    url_template: gist_url.into(),
                    enabled: true,
                    remark: Some("GitHub Gist 全网扫描公共节点与订阅".into()),
                    user_agent: None,
                })
                .await
            {
                Ok(source) => {
                    let _ = tx.send(BgMsg::SourceAdded(source.id, source.name));
                    Ok("成功添加 GitHub Gist 发现源，正在拉取节点...".into())
                }
                Err(e) => Err(e.to_string()),
            };
            if res.is_ok() {
                crate::config_file::spawn_sync_from_db(db);
            }
            let _ = tx.send(BgMsg::OpDone {
                result: res,
                unlock: true,
            });
        });
    }

    pub(crate) fn clear_ungrouped_nodes(&mut self) {
        let db = self.db.clone();
        let tx = self.tx.clone();
        self.busy = true;
        self.status = "正在清空导入节点...".into();
        self.rt.spawn(async move {
            let res = db
                .clear_ungrouped_nodes()
                .await
                .map(|count| format!("已清空导入节点（共清理 {count} 个）"))
                .map_err(|e| e.to_string());
            if res.is_ok() {
                crate::config_file::spawn_sync_from_db(db);
            }
            let _ = tx.send(BgMsg::OpDone {
                result: res,
                unlock: true,
            });
        });
    }

    pub(crate) fn clear_all_sources(&mut self) {
        let db = self.db.clone();
        let tx = self.tx.clone();
        self.status = "正在清空全部订阅源...".into();
        self.rt.spawn(async move {
            let res = db
                .clear_all_sources()
                .await
                .map(|count| format!("已清空全部 {} 个订阅源及关联节点", count))
                .map_err(|e| e.to_string());
            let _ = tx.send(BgMsg::OpDone {
                result: res,
                unlock: false,
            });
        });
    }

    pub(crate) fn toggle_source_enabled(&mut self, id: String, enabled: bool) {
        let db = self.db.clone();
        let tx = self.tx.clone();
        self.status = if enabled {
            "正在启用订阅源...".into()
        } else {
            "正在禁用订阅源...".into()
        };
        self.rt.spawn(async move {
            let result = db
                .update_source(
                    &id,
                    UpdateSource {
                        name: None,
                        url_template: None,
                        enabled: Some(enabled),
                        remark: None,
                        push_disabled: None,
                        user_agent: None,
                    },
                )
                .await
                .map(|_| {
                    if enabled {
                        "订阅源已启用".into()
                    } else {
                        "订阅源已禁用".into()
                    }
                })
                .map_err(|error| error.to_string());
            let _ = tx.send(BgMsg::OpDone {
                result,
                unlock: false,
            });
        });
    }

    /// 切换该源的节点是否参与“推送可用节点”。
    pub(crate) fn toggle_source_push(&mut self, id: String, push_disabled: bool) {
        let db = self.db.clone();
        let tx = self.tx.clone();
        self.status = if push_disabled {
            "正在把该源标记为不推送...".into()
        } else {
            "正在恢复该源的推送...".into()
        };
        self.rt.spawn(async move {
            let result = db
                .update_source(
                    &id,
                    UpdateSource {
                        name: None,
                        url_template: None,
                        enabled: None,
                        remark: None,
                        push_disabled: Some(push_disabled),
                        user_agent: None,
                    },
                )
                .await
                .map(|_| {
                    if push_disabled {
                        "该源已标记为不推送，其节点不会出现在推送里".into()
                    } else {
                        "该源已恢复推送".into()
                    }
                })
                .map_err(|error| error.to_string());
            let _ = tx.send(BgMsg::OpDone {
                result,
                unlock: false,
            });
        });
    }

    pub(crate) fn export_sources_to_clipboard(&mut self) {
        let sources: Vec<CreateSource> = self
            .sources
            .iter()
            .filter(|source| !source.is_imported())
            .map(|source| CreateSource {
                name: source.name.clone(),
                url_template: source.url_template.clone(),
                enabled: source.enabled,
                remark: source.remark.clone(),
                user_agent: source.user_agent.clone(),
            })
            .collect();
        match serde_json::to_string_pretty(&sources)
            .map_err(|error| error.to_string())
            .and_then(|json| {
                arboard::Clipboard::new()
                    .and_then(|mut clipboard| clipboard.set_text(json))
                    .map_err(|error| error.to_string())
            }) {
            Ok(()) => self.status = format!("已导出 {} 个订阅源到剪贴板", sources.len()),
            Err(error) => self.status = format!("导出订阅源失败: {error}"),
        }
    }

    pub(crate) fn import_sources_from_clipboard(&mut self) {
        let text = match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.get_text()) {
            Ok(text) => text,
            Err(error) => {
                self.status = format!("读取剪贴板失败: {error}");
                return;
            }
        };
        let sources: Vec<CreateSource> = match serde_json::from_str::<Vec<CreateSource>>(&text) {
            Ok(sources) if !sources.is_empty() => sources,
            Ok(_) => {
                self.status = "订阅源导入内容为空".into();
                return;
            }
            Err(error) => {
                self.status = format!("订阅源导入格式错误: {error}");
                return;
            }
        };
        let db = self.db.clone();
        let tx = self.tx.clone();
        self.busy = true;
        self.status = "正在导入订阅源...".into();
        self.rt.spawn(async move {
            let result = async {
                let existing = db.list_sources().await?;
                let mut imported = 0usize;
                let mut skipped = 0usize;
                for source in sources {
                    if existing.iter().any(|current| {
                        current.name == source.name && current.url_template == source.url_template
                    }) {
                        skipped += 1;
                        continue;
                    }
                    db.create_source(source).await?;
                    imported += 1;
                }
                Ok::<_, anyhow::Error>(format!(
                    "订阅源导入完成：新增 {imported}，跳过重复 {skipped}"
                ))
            }
            .await
            .map_err(|error| error.to_string());
            let _ = tx.send(BgMsg::OpDone {
                result,
                unlock: true,
            });
        });
    }

    /// 从默认主配置文件（data/vproxy.yaml）立即读取并重载全部配置
    pub(crate) fn reload_from_live_config_file(&mut self) {
        let path = crate::config_file::active_controller()
            .map(|c| c.path().to_path_buf())
            .unwrap_or_else(crate::config_file::default_config_file_path);
        let db = self.db.clone();
        let manager = self.proxy_manager.clone();
        let tx = self.tx.clone();
        self.profile_status = Some(("正在读取主配置文件并应用...".to_string(), false));
        self.rt.spawn(async move {
            let res = if let Some(ctrl) = crate::config_file::active_controller() {
                ctrl.reload_if_changed(&db, Some(&manager), true)
                    .await
                    .map(|opt| opt.unwrap_or_default())
            } else {
                match std::fs::read_to_string(&path) {
                    Ok(content) => {
                        crate::config_file::apply_config_str_to_db(&db, Some(&manager), &content)
                            .await
                    }
                    Err(e) => Err(e.into()),
                }
            };
            match res {
                Ok(report) => {
                    if let (Ok(settings), Ok(routing)) =
                        (db.get_settings().await, db.get_proxy_config().await)
                    {
                        let _ = tx.send(BgMsg::ConfigFileSynced { settings, routing });
                    }
                    let summary = crate::profile::ImportSummary {
                        sources_added: report.sources_added,
                        sources_updated: report.sources_updated,
                        custom_nodes_imported: report.custom_nodes_imported,
                        routing_updated: report.routing_updated,
                        settings_updated: report.settings_updated,
                    };
                    let _ = tx.send(BgMsg::ProfileImported(Ok(summary)));
                }
                Err(error) => {
                    let _ = tx.send(BgMsg::ProfileImported(Err(format!("{error:#}"))));
                }
            }
        });
    }

    /// 导出完整统一配置至本地 data/backups/ 目录并复制到剪贴板
    pub(crate) fn export_profile_to_backup(&mut self) {
        let db = self.db.clone();
        let tx = self.tx.clone();
        self.profile_status = Some(("正在导出完整配置...".to_string(), false));
        self.rt.spawn(async move {
            let res = async {
                let profile = crate::profile::export_unified_profile(
                    &db,
                    Some(crate::constants::brand::DEFAULT_PROFILE_BACKUP_NAME.into()),
                    true,
                )
                .await?;
                let yaml = crate::profile::to_yaml(&profile)?;
                let path = crate::profile::save_backup_file(&yaml)?;
                if let Ok(mut clipboard) = arboard::Clipboard::new() {
                    let _ = clipboard.set_text(yaml);
                }
                Ok(format!(
                    "配置已成功备份至: {}（已复制到剪贴板）",
                    path.display()
                ))
            }
            .await
            .map_err(|e: anyhow::Error| e.to_string());
            let _ = tx.send(BgMsg::ProfileExported(res));
        });
    }

    /// 另存为统一配置文件到用户指定路径
    pub(crate) fn export_profile_to_file(&mut self) {
        let db = self.db.clone();
        let tx = self.tx.clone();
        self.profile_status = Some(("正在选择保存路径...".to_string(), false));
        self.rt.spawn(async move {
            let res = async {
                let profile = crate::profile::export_unified_profile(
                    &db,
                    Some("VProxy 配置文件".into()),
                    true,
                )
                .await?;
                let yaml = crate::profile::to_yaml(&profile)?;
                let file = rfd::AsyncFileDialog::new()
                    .add_filter("YAML 配置文件", &["yaml", "yml"])
                    .set_file_name(crate::constants::brand::DEFAULT_PROFILE_FILE_NAME)
                    .add_filter("YAML 配置文件 (*.yaml, *.yml)", &["yaml", "yml"])
                    .add_filter("全部文件 (*.*)", &["*"])
                    .save_file()
                    .await;
                if let Some(handle) = file {
                    let path = handle.path();
                    std::fs::write(path, yaml)?;
                    Ok(format!("已成功导出至文件: {}", path.display()))
                } else {
                    Ok("已取消另存为操作".to_string())
                }
            }
            .await
            .map_err(|e: anyhow::Error| e.to_string());
            let _ = tx.send(BgMsg::ProfileExported(res));
        });
    }

    /// 从用户选择的本地统一配置文件导入还原
    pub(crate) fn import_profile_from_file(&mut self) {
        let db = self.db.clone();
        let tx = self.tx.clone();
        self.profile_status = Some(("正在打开文件选择器...".to_string(), false));
        self.rt.spawn(async move {
            let file = rfd::AsyncFileDialog::new()
                .set_title("选择统一配置文件进行恢复")
                .add_filter(
                    "统一配置文件 (*.yaml, *.yml, *.json)",
                    &["yaml", "yml", "json"],
                )
                .add_filter("全部文件 (*.*)", &["*"])
                .pick_file()
                .await;
            if let Some(handle) = file {
                let path = handle.path();
                let res = async {
                    let content = std::fs::read_to_string(path)?;
                    let profile = crate::profile::from_str(&content)?;
                    crate::profile::import_unified_profile(&db, &profile, false).await
                }
                .await
                .map_err(|e: anyhow::Error| e.to_string());
                let _ = tx.send(BgMsg::ProfileImported(res));
            } else {
                let _ = tx.send(BgMsg::ProfileExported(Ok("已取消文件导入操作".to_string())));
            }
        });
    }

    /// 从剪贴板中的配置文本还原统一配置
    pub(crate) fn import_profile_from_clipboard(&mut self) {
        let text = match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.get_text()) {
            Ok(text) if !text.trim().is_empty() => text,
            Ok(_) => {
                self.profile_status = Some(("剪贴板内容为空".to_string(), true));
                return;
            }
            Err(e) => {
                self.profile_status = Some((format!("读取剪贴板失败: {e}"), true));
                return;
            }
        };
        let db = self.db.clone();
        let tx = self.tx.clone();
        self.profile_status = Some(("正在解析剪贴板配置并还原...".to_string(), false));
        self.rt.spawn(async move {
            let res = async {
                let profile = crate::profile::from_str(&text)?;
                crate::profile::import_unified_profile(&db, &profile, false).await
            }
            .await
            .map_err(|e: anyhow::Error| e.to_string());
            let _ = tx.send(BgMsg::ProfileImported(res));
        });
    }

    pub(crate) fn analyze_source_homogeneity(&mut self) {
        if self.homogeneity_busy {
            return;
        }
        self.homogeneity_busy = true;
        self.status = "正在分析订阅源同质化与节点重合率...".into();
        let db = self.db.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let res = db
                .analyze_source_homogeneity()
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(BgMsg::SourceHomogeneityAnalyzed(res));
        });
    }

    /// 按勾选执行反向剔除：`ids` 来自同质化对话框的复选框，`delete_records` 决定删除还是仅禁用。
    pub(crate) fn prune_homogenized_sources(&mut self, ids: Vec<String>, delete_records: bool) {
        if self.homogeneity_busy {
            return;
        }
        if ids.is_empty() {
            self.status = "请先勾选需要剔除的订阅源".into();
            return;
        }

        self.homogeneity_busy = true;
        let action = if delete_records { "删除" } else { "禁用" };
        self.status = format!("正在批量{} {} 个订阅源...", action, ids.len());
        let db = self.db.clone();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let res = db
                .prune_homogenized_sources(&ids, delete_records)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(BgMsg::SourceHomogeneityPruned(res));
        });
    }

    pub(crate) fn fetch_one(&mut self, id: String) {
        if id == crate::plugin::GIST_SOURCE_ID
            || self
                .sources
                .iter()
                .any(|s| s.id == id && s.url_template.starts_with("gist://"))
        {
            self.discover_gists();
            return;
        }
        if self.busy {
            self.status = "订阅批量拉取或其它任务正在进行中，请等待当前任务完成".into();
            return;
        }
        if self.active_source_fetches.contains(&id) || self.tasks.is_source_active(&id) {
            self.status = "该订阅源正在拉取，请等待当前请求结束".into();
            return;
        }
        let collector = self.collector.clone();
        let tx = self.tx.clone();
        let app_proxy = self.subscription_proxy_url();
        self.active_source_fetches.insert(id.clone());
        self.status = "正在拉取订阅源...".into();
        self.rt.spawn(async move {
            let mut res = collector.fetch_one(&id).await.map_err(|e| e.to_string());
            let should_fallback = match &res {
                Ok(f) => !f.success,
                Err(_) => true,
            };
            if should_fallback {
                let proxy_candidates = collect_proxy_candidates(app_proxy).await;
                for proxy_url in &proxy_candidates {
                    if let Ok(proxy_res) = collector.fetch_one_with_proxy(&id, proxy_url).await {
                        if proxy_res.success {
                            res = Ok(proxy_res);
                            break;
                        }
                    }
                }
            }
            let _ = tx.send(BgMsg::FetchOneDone {
                source_id: id,
                result: res,
            });
        });
    }

    pub(crate) fn fetch_one_via_proxy(&mut self, id: String) {
        if id == crate::plugin::GIST_SOURCE_ID
            || self
                .sources
                .iter()
                .any(|s| s.id == id && s.url_template.starts_with("gist://"))
        {
            self.discover_gists();
            return;
        }
        let proxy_url = self
            .subscription_proxy_url()
            .or_else(crate::system_proxy::current_system_proxy_url);
        if self.busy {
            self.status = "订阅批量拉取或其它任务正在进行中，请等待当前任务完成".into();
            return;
        }
        let Some(proxy_url) = proxy_url else {
            self.status = "请先启动内核或开启系统代理，再使用代理拉取订阅".into();
            return;
        };
        if self.active_source_fetches.contains(&id) || self.tasks.is_source_active(&id) {
            self.status = "该订阅源正在拉取，请等待当前请求结束".into();
            return;
        }
        let collector = self.collector.clone();
        let tx = self.tx.clone();
        self.active_source_fetches.insert(id.clone());
        self.status = "正在通过代理拉取订阅源...".into();
        self.rt.spawn(async move {
            let res = collector
                .fetch_one_with_proxy(&id, &proxy_url)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(BgMsg::FetchOneDone {
                source_id: id,
                result: res,
            });
        });
    }

    pub(crate) fn fetch_all(&mut self) {
        if self.busy || self.tasks.has_active_fetch() || !self.active_source_fetches.is_empty() {
            self.status = "订阅拉取正在进行中，请等待当前任务完成".into();
            return;
        }
        let collector = self.collector.clone();
        let tx = self.tx.clone();
        let app_proxy = self.subscription_proxy_url();
        self.busy = true;
        self.status = "正在拉取全部启用源...".into();
        self.rt.spawn(async move {
            let progress_tx = tx.clone();
            let mut res = collector
                .fetch_all_enabled_with_progress(Some(move |done, total| {
                    let _ = progress_tx.send(BgMsg::FetchProgress { done, total });
                }))
                .await
                .map_err(|e| e.to_string());
            match &mut res {
                Ok(list) => {
                    // 仅对直连失败的订阅源走代理补拉，避免因个别源失败把已成功的源再拉一遍。
                    let failed_indices = failed_source_targets(list);
                    if !failed_indices.is_empty() {
                        let proxy_candidates = collect_proxy_candidates(app_proxy).await;
                        if !proxy_candidates.is_empty() {
                            for (idx, source_id) in failed_indices {
                                for proxy_url in &proxy_candidates {
                                    if let Ok(proxy_res) =
                                        collector.fetch_one_with_proxy(&source_id, proxy_url).await
                                    {
                                        if proxy_res.success {
                                            list[idx] = proxy_res;
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                Err(_) => {
                    let proxy_candidates = collect_proxy_candidates(app_proxy).await;
                    for proxy_url in &proxy_candidates {
                        let progress_tx = tx.clone();
                        if let Ok(proxy_res) = collector
                            .fetch_all_enabled_with_proxy(
                                proxy_url,
                                Some(move |done, total| {
                                    let _ = progress_tx.send(BgMsg::FetchProgress { done, total });
                                }),
                            )
                            .await
                        {
                            res = Ok(proxy_res);
                            break;
                        }
                    }
                }
            }
            let _ = tx.send(BgMsg::FetchAllDone(res));
        });
    }

    pub(crate) fn fetch_all_via_proxy(&mut self) {
        if self.busy || self.tasks.has_active_fetch() || !self.active_source_fetches.is_empty() {
            self.status = "订阅拉取正在进行中，请等待当前任务完成".into();
            return;
        }
        let proxy_url = self
            .subscription_proxy_url()
            .or_else(crate::system_proxy::current_system_proxy_url);
        if self.busy {
            self.status = "订阅批量拉取或其它任务正在进行中，请等待当前任务完成".into();
            return;
        }
        let Some(proxy_url) = proxy_url else {
            self.status = "请先启动内核或开启系统代理，再使用代理拉取订阅".into();
            return;
        };
        let collector = self.collector.clone();
        let tx = self.tx.clone();
        self.busy = true;
        self.status = "正在通过代理拉取全部启用源...".into();
        self.rt.spawn(async move {
            let progress_tx = tx.clone();
            let res = collector
                .fetch_all_enabled_with_proxy(
                    &proxy_url,
                    Some(move |done, total| {
                        let _ = progress_tx.send(BgMsg::FetchProgress { done, total });
                    }),
                )
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(BgMsg::FetchAllDone(res));
        });
    }

    pub(crate) fn subscription_proxy_url(&self) -> Option<String> {
        self.proxy_status
            .local_proxy_active()
            .then(|| format!("http://127.0.0.1:{}", self.proxy_status.mixed_port))
    }

    /// 持久化 Gist 发现配置（选中协议与爬取页数）到数据库
    pub(crate) fn save_gist_config(&mut self) {
        let enabled_queries: Vec<&str> = crate::collector::GIST_DISCOVERY_QUERIES
            .iter()
            .zip(self.gist_query_flags.iter())
            .filter_map(|(query, &flag)| flag.then_some(*query))
            .collect();
        let queries_str = if enabled_queries.is_empty() {
            crate::collector::GIST_DISCOVERY_DEFAULT_QUERY.to_string()
        } else {
            enabled_queries.join(",")
        };
        let pages = self.gist_pages.clamp(1, 300) as u32;
        self.settings.gist_pages = pages;
        self.settings.gist_queries = queries_str.clone();
        let db = self.db.clone();
        self.rt.spawn(async move {
            let _ = db
                .update_settings(crate::models::UpdateSettings {
                    gist_pages: Some(pages),
                    gist_queries: Some(queries_str),
                    ..Default::default()
                })
                .await;
        });
    }

    /// 独立的 Gist 发现：翻页拉取 gist 搜索结果，可用的 gist 注册为源、节点进节点列表。
    #[allow(dead_code)]
    pub(crate) fn discover_gists(&mut self) {
        if self.busy || self.tasks.has_active_fetch() {
            self.status = "已有拉取或其它任务正在进行中，请稍候".into();
            return;
        }
        self.save_gist_config();
        let pages = self.gist_pages.clamp(1, 300);
        let queries: Vec<String> = crate::collector::GIST_DISCOVERY_QUERIES
            .iter()
            .zip(self.gist_query_flags.iter())
            .filter(|(_, on)| **on)
            .map(|(query, _)| query.to_string())
            .collect();
        if queries.is_empty() {
            self.status = "请先勾选至少一个 Gist 查询词".into();
            return;
        }
        let collector = self.collector.clone();
        let tx = self.tx.clone();
        let app_proxy = self.subscription_proxy_url();
        self.busy = true;
        self.status = format!(
            "正在发现 Gist（{}，最多扫描 {pages} 页）...",
            queries.join("+")
        );
        self.rt.spawn(async move {
            // 代理候选链：应用内代理 → Windows 系统代理（v2rayN 等）→ 直连。
            // gist.github.com 直连常被 TCP 阻断，前一档第 1 页拉取失败就换下一档。
            let mut candidates: Vec<Option<String>> = Vec::new();
            if let Some(url) = app_proxy {
                candidates.push(Some(url));
            }
            if let Ok(Some(url)) =
                tokio::task::spawn_blocking(crate::system_proxy::current_system_proxy_url).await
            {
                if !candidates.contains(&Some(url.clone())) {
                    candidates.push(Some(url));
                }
            }
            candidates.push(None);

            let describe = |candidate: &Option<String>| match candidate {
                Some(url) => format!("走代理 {url}"),
                None => "直连".to_string(),
            };
            // 逐个查询词扫描；seen 去重在库里全局生效，重复出现的 gist 不会重复注册。
            // 每档失败才换下一档；换档前的原因留进 earlier_failures，别让最后一档
            // （通常是直连）的报错把更接近成功的代理档错误盖掉。
            let mut earlier_failures: Vec<String> = Vec::new();
            let mut per_query: Vec<String> = Vec::new();
            let mut total_pages = 0usize;
            let mut total_registered = 0usize;
            let mut total_nodes = 0usize;
            let mut total_skipped = 0usize;
            let mut total_rejected = 0usize;
            let mut total_pending = 0usize;

            for query in &queries {
                let mut last: Option<Result<crate::collector::GistDiscoverySummary, String>> =
                    None;
                for candidate in &candidates {
                    // 同一档原地重试再换档：经 Cloudflare Worker 型出口打 GitHub 实测约一半
                    // 请求在 TLS 握手中途被掐（整 5 秒断），成功的那些都是亚秒级 —— 是抖动，
                    // 不是这条链路死了。直连档没有重试价值（TCP 直接被阻断），所以重试次数
                    // 只给代理档用。
                    let retries = if candidate.is_some() {
                        GIST_PAGE_RETRIES
                    } else {
                        0
                    };
                    let mut outcome: Option<Result<crate::collector::GistDiscoverySummary, String>> =
                        None;
                    let mut attempts = 0usize;
                    for attempt in 0..=retries {
                        attempts = attempt + 1;
                        if attempt > 0 {
                            let _ = tx.send(BgMsg::Status(format!(
                                "正在重试 Gist 发现（{query}，{}，第 {attempts} 次）...",
                                describe(candidate)
                            )));
                            tokio::time::sleep(std::time::Duration::from_secs(attempt as u64))
                                .await;
                        }
                        let _ = tx.send(BgMsg::Status(format!(
                            "正在发现 Gist（{query}，最多 {pages} 页，{}）...",
                            describe(candidate)
                        )));
                        let current = match candidate {
                            Some(url) => match collector.with_proxy(url) {
                                Ok(proxied) => proxied
                                    .discover_gists(query, pages)
                                    .await
                                    .map_err(|e| e.to_string()),
                                Err(error) => Err(error.to_string()),
                            },
                            None => collector
                                .discover_gists(query, pages)
                                .await
                                .map_err(|e| e.to_string()),
                        };
                        let flaky = matches!(
                            &current,
                            Ok(summary)
                                if summary.pages_scanned <= 1
                                    && summary.stopped_reason.contains("拉取失败")
                        );
                        outcome = Some(current);
                        if !flaky {
                            break;
                        }
                    }
                    let outcome = outcome.unwrap_or(Err("未发起任何请求".into()));
                    let retry_with_next = matches!(
                        &outcome,
                        Ok(summary)
                            if summary.pages_scanned <= 1
                                && summary.stopped_reason.contains("拉取失败")
                    );
                    if retry_with_next {
                        let reason = match &outcome {
                            Ok(summary) => summary.stopped_reason.clone(),
                            Err(error) => error.clone(),
                        };
                        earlier_failures.push(format!(
                            "{query} {}（试了 {attempts} 次）：{}",
                            describe(candidate),
                            reason
                        ));
                    }
                    last = Some(outcome);
                    if !retry_with_next {
                        break;
                    }
                }
                match last.unwrap_or_else(|| Err("未尝试任何代理候选".into())) {
                    Ok(summary) => {
                        total_pages += summary.pages_scanned;
                        total_registered += summary.registered;
                        total_nodes += summary.nodes;
                        total_skipped += summary.skipped;
                        total_rejected += summary.rejected;
                        total_pending += summary.pending;
                        per_query.push(format!(
                            "{query}：新增 {} 源（{} 节点），{}",
                            summary.registered, summary.nodes, summary.stopped_reason
                        ));
                    }
                    Err(error) => per_query.push(format!("{query}：{error}")),
                }
            }

            let mut message = format!(
                "Gist 发现完成：扫描 {} 页，新增 {} 个源（{} 节点），跳过已有 {}，无节点丢弃 {}，待重试 {}；{}",
                total_pages,
                total_registered,
                total_nodes,
                total_skipped,
                total_rejected,
                total_pending,
                per_query.join("；")
            );
            if !earlier_failures.is_empty() {
                message.push_str(&format!("；此前尝试：{}", earlier_failures.join("；")));
            }
            let _ = tx.send(BgMsg::GistDiscoveryDone(Ok(message)));
        });
    }

    pub(crate) fn reset_seen_gists(&mut self) {
        let db = self.db.clone();
        let tx = self.tx.clone();
        self.status = "正在重置 Gist 发现历史...".into();
        self.rt.spawn(async move {
            let res = db.clear_seen_gists().await;
            let _ = tx.send(BgMsg::OpDone {
                result: res
                    .map(|count| {
                        format!("已清空 {count} 条已见 Gist 记录，现在可以重新发现全部节点")
                    })
                    .map_err(|e| e.to_string()),
                unlock: false,
            });
        });
    }
}

async fn collect_proxy_candidates(app_proxy: Option<String>) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(url) = app_proxy {
        candidates.push(url);
    }
    if let Some(url) = tokio::task::spawn_blocking(crate::system_proxy::current_system_proxy_url)
        .await
        .ok()
        .flatten()
    {
        if !candidates.contains(&url) {
            candidates.push(url);
        }
    }
    candidates
}

fn failed_source_targets(list: &[crate::models::FetchResult]) -> Vec<(usize, String)> {
    list.iter()
        .enumerate()
        .filter(|(_, item)| !item.success)
        .map(|(idx, item)| (idx, item.source_id.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::failed_source_targets;
    use crate::models::FetchResult;

    fn sample_fetch_result(source_id: &str, success: bool) -> FetchResult {
        FetchResult {
            source_id: source_id.to_string(),
            source_name: format!("src-{source_id}"),
            resolved_url: format!("https://example.com/{source_id}"),
            success,
            message: String::new(),
            node_count: usize::from(success),
            extracted_rules: Vec::new(),
        }
    }

    #[test]
    fn failed_source_targets_skips_succeeded_subscriptions() {
        let results = vec![
            sample_fetch_result("s1", true),
            sample_fetch_result("s2", false),
            sample_fetch_result("s3", true),
            sample_fetch_result("s4", false),
        ];
        assert_eq!(
            failed_source_targets(&results),
            vec![(1, "s2".to_string()), (3, "s4".to_string())]
        );
    }
}
