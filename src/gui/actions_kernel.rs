use super::*;

impl VpnApp {
    /// 要放行的程序：本程序 + 已下载的内核 exe（按路径，重编译/换版本路径不变）。
    pub(crate) fn firewall_targets() -> Vec<std::path::PathBuf> {
        let mut programs = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            programs.push(exe);
        }
        let root = crate::kernel::managed_kernel_root();
        for kind in [
            crate::kernel::KernelKind::Mihomo,
            crate::kernel::KernelKind::Xray,
            crate::kernel::KernelKind::SingBox,
            crate::kernel::KernelKind::Meow,
            crate::kernel::KernelKind::VpCore,
        ] {
            programs.push(
                root.join(kind.directory_name())
                    .join(kind.executable_name()),
            );
        }
        programs
    }

    /// 写防火墙允许规则。netsh 要管理员权限，非提权时会失败并把原因显示出来。
    pub(crate) fn apply_firewall_rules(&mut self) {
        let programs = Self::firewall_targets();
        let tx = self.tx.clone();
        self.status = "正在写入防火墙允许规则...".into();
        self.rt.spawn_blocking(move || {
            let result =
                crate::platform::firewall::ensure_all(&programs).map_err(|e| e.to_string());
            let _ = tx.send(BgMsg::FirewallApplied(result));
        });
    }

    /// 「下载内核」弹框里点开始走这条：源与（本地导入时的）zip 路径都由弹框决定。
    /// `remember_source` = 把人选的这种记成默认；自动预备那条传 false —— 它每试一档
    /// 就把设置改掉的话，阶梯的第一档会被上一次运行撞墙的那一种占掉。
    pub(crate) fn update_kernel_from(
        &mut self,
        kind: KernelKind,
        source: crate::kernel::KernelSource,
        local_file: Option<std::path::PathBuf>,
        remember_source: bool,
    ) {
        // 内核正在运行也允许更新：Windows 上"运行中的 exe 可改名"让替换舞蹈照常成立
        // （vpcore.exe → vpcore.exe.backup 后新文件落回原路径，运行中的旧镜像不受影响）。
        // 成功后自动重启代理，让新内核立刻生效；失败则回滚、代理全程在线。
        if source == crate::kernel::KernelSource::Local && local_file.is_none() {
            self.status = "本地导入要先选好 zip 文件".into();
            return;
        }
        if self.kernel_busy {
            self.status = "已有内核下载或更新任务正在进行中".into();
            return;
        }
        self.restart_after_kernel_update = self.proxy_status.kernel_in_use(kind);
        self.prepare_in_flight = false;
        if self.restart_after_kernel_update {
            self.status = format!(
                "{} 正在运行，更新完成后将自动重启代理以启用新内核",
                kind.display_name()
            );
        }
        let manager = self.kernel_manager.clone();
        let tx = self.tx.clone();
        let cancelled = self.kernel_cancel.clone();
        let proxy_url = self
            .proxy_status
            .local_proxy_active()
            .then(|| format!("http://127.0.0.1:{}", self.proxy_status.mixed_port));
        cancelled.store(false, Ordering::Relaxed);
        self.kernel_busy = true;
        self.kernel_progress = Some(KernelUpdateProgress {
            kind,
            stage: crate::kernel::KernelUpdateStage::Checking,
            downloaded: 0,
            total: 0,
            bytes_per_second: 0.0,
            message: format!("准备下载 {}...", kind.display_name()),
        });
        // 记住这次用的方式：弹框下次打开、以及 HTTP API 的更新都按它走。
        if remember_source {
            self.edit_kernel_source = source.id().to_string();
            self.save_settings();
        }
        self.status = format!(
            "正在下载并校验 {}（{}）...",
            kind.display_name(),
            source.label()
        );
        self.rt.spawn(async move {
            let result = manager
                .update_with_options(kind, proxy_url, source, local_file, cancelled, {
                    let tx = tx.clone();
                    move |progress| {
                        let _ = tx.send(BgMsg::KernelProgress(progress));
                    }
                })
                .await
                .map(|result| result.message)
                .map_err(|error| error.to_string());
            let _ = tx.send(BgMsg::KernelUpdated(result));
        });
    }

    pub(crate) fn open_kernel_history_dialog(&mut self, kind: KernelKind) {
        self.kernel_history_kind = Some(kind);
        self.show_kernel_history_dialog = true;
        self.kernel_history_source = self.edit_kernel_source.clone();
        self.refresh_kernel_history(kind);
    }

    pub(crate) fn refresh_kernel_history(&mut self, kind: KernelKind) {
        self.kernel_history_loading = true;
        self.kernel_history_error = None;
        self.kernel_history_entries.clear();
        let manager = self.kernel_manager.clone();
        let tx = self.tx.clone();
        let proxy_url = self
            .proxy_status
            .local_proxy_active()
            .then(|| format!("http://127.0.0.1:{}", self.proxy_status.mixed_port));
        self.rt.spawn(async move {
            let result = manager
                .list_history_with_proxy(kind, proxy_url)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(BgMsg::KernelHistoryLoaded { kind, result });
        });
    }

    pub(crate) fn install_kernel_version(
        &mut self,
        kind: KernelKind,
        tag: String,
        source: crate::kernel::KernelSource,
    ) {
        if self.kernel_busy {
            self.status = "已有内核下载或更新任务正在进行中".into();
            return;
        }
        self.restart_after_kernel_update = self.proxy_status.kernel_in_use(kind);
        self.prepare_in_flight = false;
        let manager = self.kernel_manager.clone();
        let tx = self.tx.clone();
        let cancelled = self.kernel_cancel.clone();
        let proxy_url = self
            .proxy_status
            .local_proxy_active()
            .then(|| format!("http://127.0.0.1:{}", self.proxy_status.mixed_port));
        cancelled.store(false, Ordering::Relaxed);
        self.kernel_busy = true;
        self.kernel_progress = Some(KernelUpdateProgress {
            kind,
            stage: crate::kernel::KernelUpdateStage::Checking,
            downloaded: 0,
            total: 0,
            bytes_per_second: 0.0,
            message: format!("准备下载 {}...", kind.display_name()),
        });
        self.edit_kernel_source = source.id().to_string();
        self.save_settings();
        self.status = if self.restart_after_kernel_update {
            format!(
                "{} 正在运行，切换至 {tag} 完成后将自动重启代理",
                kind.display_name()
            )
        } else {
            format!(
                "正在下载 {} {tag}（{}）...",
                kind.display_name(),
                source.label()
            )
        };
        self.rt.spawn(async move {
            let result = manager
                .install_version_with_proxy(kind, tag, proxy_url, source, cancelled, {
                    let tx = tx.clone();
                    move |progress| {
                        let _ = tx.send(BgMsg::KernelProgress(progress));
                    }
                })
                .await
                .map(|result| result.message)
                .map_err(|error| error.to_string());
            let _ = tx.send(BgMsg::KernelUpdated(result));
        });
    }

    pub(crate) fn is_kernel_available(&self, kind: KernelKind) -> bool {
        if let Some(info) = self.kernels.iter().find(|k| k.kind == kind) {
            info.available
        } else {
            crate::kernel::find_kernel_executable(kind).is_some()
        }
    }

    pub(crate) fn is_kernel_downloading(&self, kind: KernelKind) -> bool {
        self.kernel_busy
            && self
                .kernel_progress
                .as_ref()
                .is_some_and(|p| p.kind == kind)
    }

    pub(crate) fn kernel_preference_option_label(
        &self,
        pref: KernelPreference,
        base: &str,
    ) -> String {
        match pref.kernel() {
            Some(kind) if self.is_kernel_downloading(kind) => format!("{base} · 下载中…"),
            Some(kind) if !self.is_kernel_available(kind) => format!("{base} · 未下载 ↓"),
            _ => base.to_string(),
        }
    }

    pub(crate) fn maybe_auto_download_selected_kernel(&mut self, pref: KernelPreference) {
        let Some(kind) = pref.kernel() else {
            return;
        };
        if self.is_kernel_available(kind) {
            return;
        }
        if self.kernel_busy {
            self.status = format!(
                "内核下载中：请等待当前内核任务完成后再下载 {}",
                kind.display_name()
            );
            return;
        }
        let has_local_proxy = self.proxy_status.local_proxy_active()
            || crate::system_proxy::current_system_proxy_url().is_some();
        let configured = crate::kernel::source_from_id(&self.settings.kernel_source);
        let source = if configured == crate::kernel::KernelSource::Local {
            crate::gui::prepare::auto_prepare_source(configured, 1, has_local_proxy)
        } else {
            configured
        };
        self.update_kernel_from(kind, source, None, false);
        self.status = format!(
            "内核下载中：正在下载 {}（{}）...",
            kind.display_name(),
            source.label()
        );
    }

    /// 打开某个内核的下载弹框（下载方式沿用上次记下的那个）。
    pub(crate) fn open_kernel_download(&mut self, kind: KernelKind) {
        self.kernel_dialog_kind = Some(kind);
        self.kernel_dialog_source = crate::kernel::source_from_id(&self.settings.kernel_source)
            .id()
            .to_string();
        self.show_kernel_dialog = true;
    }

    /// 盘上到底有没有任何一个内核。**同步查文件系统**，不用 `self.kernels`：
    /// 那份列表是异步刷新的，第一帧时还是空的，拿它判断会在装好内核的机器上
    /// 误判成"没内核"然后自己开始下载。
    pub(crate) fn kernel_installed() -> bool {
        [
            crate::kernel::KernelKind::Mihomo,
            crate::kernel::KernelKind::SingBox,
            crate::kernel::KernelKind::Xray,
            crate::kernel::KernelKind::Meow,
            crate::kernel::KernelKind::VpCore,
        ]
        .into_iter()
        .any(|kind| crate::kernel::find_kernel_executable(kind).is_some())
    }

    /// 缓存版：5 秒之内的答案直接用。徽章和自动预备都读这个，不各查各的盘。
    pub(crate) fn kernel_installed_cached(&mut self) -> bool {
        const TTL: std::time::Duration = std::time::Duration::from_secs(5);
        if let Some((value, at)) = self.kernel_cache {
            if at.elapsed() < TTL {
                return value;
            }
        }
        let value = Self::kernel_installed();
        self.kernel_cache = Some((value, std::time::Instant::now()));
        value
    }

    /// 「预备」状态下自己把缺的内核下载下来，下载方式用他设置里记着的那个。
    pub(crate) fn maybe_auto_prepare(&mut self) {
        let proxy_active = matches!(
            self.proxy_status.state,
            ProxyState::Running | ProxyState::Degraded | ProxyState::Starting
        );
        let has_kernel = self.kernel_installed_cached();
        if !prepare::should_download_kernel(
            self.settings.auto_prepare_kernel,
            has_kernel,
            proxy_active,
            self.kernel_busy,
            self.prepare_attempts,
            self.prepare_last_at.map(|at| at.elapsed()),
        ) {
            return;
        }
        self.prepare_attempts += 1;
        self.prepare_last_at = Some(std::time::Instant::now());
        // 「本地代理」= 应用内 mixed 口在跑，或 Windows 系统代理有值。预备状态下前者必然没在跑，
        // 所以这一档实际用的就是系统代理；没挂代理就不排它（见 prepare::auto_prepare_source）。
        let has_local_proxy = self.proxy_status.local_proxy_active()
            || crate::system_proxy::current_system_proxy_url().is_some();
        let source = prepare::auto_prepare_source(
            crate::kernel::source_from_id(&self.settings.kernel_source),
            self.prepare_attempts,
            has_local_proxy,
        );
        // 先把要写的东西算成局部值：format! 里直接调 `self.kernel_installed_cached()`
        // 会和后面的可变借用打架（那一步本来就是可变操作）。
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(|dir| dir.display().to_string()))
            .unwrap_or_else(|| "未知".to_string());
        crate::startup_log(&format!(
            "[预备] 第 {}/{} 次自动下载内核：方式={} 本地代理={} 代理在跑={} 盘上已有内核={} 程序目录={}",
            self.prepare_attempts,
            prepare::MAX_AUTO_ATTEMPTS,
            source.label(),
            if has_local_proxy { "有" } else { "没有" },
            proxy_active,
            has_kernel,
            exe_dir
        ));
        self.status = format!(
            "预备状态：没装内核，自动下载 vp-core（第 {}/{} 次，{}）",
            self.prepare_attempts,
            prepare::MAX_AUTO_ATTEMPTS,
            source.label()
        );
        self.update_kernel_from(KernelKind::VpCore, source, None, false);
        self.prepare_in_flight = true;
    }

    /// 新安装或缺少分流数据库时，在程序启动后自动于后台极速拉取完整的 GeoIP / GeoSite 规则文件。
    pub(crate) fn maybe_auto_download_geo(&mut self) {
        if self.geo_auto_attempted || self.geo_updating {
            return;
        }
        let dir = crate::geo::mihomo_dir();
        if crate::geo::geo_ready(&dir) {
            self.geo_auto_attempted = true;
            return;
        }
        self.geo_auto_attempted = true;
        self.geo_updating = true;
        self.status = "新安装首次运行：正在极速自动拉取 GeoIP / GeoSite 分流规则文件...".into();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let result = crate::geo::provision(&dir, None, false)
                .await
                .map(|detail| format!("Geo 分流规则库自动就绪：{detail}"));
            let _ = tx.send(BgMsg::GeoUpdated(result.map_err(|e| e.to_string())));
        });
    }

    pub(crate) fn update_geo_data(&mut self) {
        if self.geo_updating {
            return;
        }
        self.geo_updating = true;
        let running = self.proxy_status.kernel_serving();
        let port = self.proxy_status.controller_port;
        let secret = self.proxy_status.controller_secret.clone();
        let active_kernel = self.proxy_status.kernel;
        let service_snapshot = cfg!(target_os = "macos") && self.proxy_status.mode.has_tun();
        let mixed_port = self.proxy_status.mixed_port;
        let tx = self.tx.clone();

        self.status = "正在拉取最新 GeoIP / GeoSite 规则文件并分发到所有内核...".into();
        self.rt.spawn(async move {
            let proxy_addr = if running {
                Some(format!("http://127.0.0.1:{mixed_port}"))
            } else {
                None
            };
            let main_dir = crate::geo::mihomo_dir();
            // 1. 统一先将最新的 geosite.dat 和 geoip.dat 下载到基础目录（若有代理则走代理加速，若无则直连极速 CDN 镜像）
            let dl_res = crate::geo::provision(&main_dir, proxy_addr.as_deref(), true).await;
            match dl_res {
                Ok(detail) => {
                    // 2. 下载成功后，自动将最新文件通过硬链接/复制秒级同步分发至所有内核目录（vp_core, meow, xray, shoes 等），杜绝重复下载
                    let synced = crate::geo::sync_geo_to_all_kernels(&main_dir);
                    let sync_summary = if synced.is_empty() {
                        "所有内核已全部保持最新".to_string()
                    } else {
                        format!("已同步至全部内核目录 (共 {} 项)", synced.len())
                    };

                    // The macOS TUN service uses a protected copy of these files.
                    // Reloading that copy cannot apply a user-directory update.
                    let mut activation = String::new();
                    if running && active_kernel == Some(crate::kernel::KernelKind::Mihomo) {
                        if service_snapshot {
                            activation =
                                "；重启代理后应用新规则，后台服务更新时需要一次系统授权".into();
                        } else {
                            let reload = async {
                                let client = reqwest::Client::builder()
                                    .no_proxy()
                                    .timeout(std::time::Duration::from_secs(10))
                                    .build()?;
                                crate::proxy::with_controller_auth(
                                    client.post(format!("http://127.0.0.1:{port}/configs/geo")),
                                    &secret,
                                )
                                .send()
                                .await?
                                .error_for_status()?;
                                Ok::<_, reqwest::Error>(())
                            }
                            .await;
                            activation = match reload {
                                Ok(()) => "；运行中的内核已重载".into(),
                                Err(error) => format!("；内核重载失败：{error}，重启代理后生效"),
                            };
                        }
                    }

                    let msg = format!("Geo 规则文件已更新：{detail}，{sync_summary}{activation}");
                    let _ = tx.send(BgMsg::GeoUpdated(Ok(msg)));
                }
                Err(e) => {
                    let _ = tx.send(BgMsg::GeoUpdated(Err(format!("更新分流数据库失败: {e}"))));
                }
            }
        });
    }
}
