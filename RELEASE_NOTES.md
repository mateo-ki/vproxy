# 🚀 VProxy v1.17.23 发布说明 / Release Notes

🎉 **VProxy v1.17.23** 正式发布！本版本对齐上游 **VP-Core v1.7.21** 稳定性大改，并集中修复连接审计规则筛选/快捷加规、订阅分流规则隔离、数据库分片索引一致性、测速取消竞态及 Windows 安装包换目录升级（[#27](https://github.com/mateo-ki/vproxy/issues/27), [#28](https://github.com/mateo-ki/vproxy/issues/28)）。

### 🎯 连接与 DNS 审计、规则覆盖准确性（`gui/views/proxy/connections.rs`, `rules.rs`, `gui/mod.rs`）
- **未匹配列表与 `➕ 规则` 按钮完全联动**：`筛选未匹配规则` 与行尾 `➕ 规则` 按钮统一只对尚未被生效规则覆盖的连接/DNS 记录出现，并保留已命中规则的匹配列表项（修复在 `VP-Core` 下 `destinationIP` 为空及 `Subscription` 模式下规则覆盖误判）。
- **`Subscription` 与规则模式严格隔离 & 匹配补齐**：修复添加/保存规则时误把订阅规则覆盖写坏 `IP-CIDR6`/`DOMAIN-REGEX`/策略组名或重复发射的问题；为规则覆盖判定增加 60FPS 解析缓存，补齐 `RuleMatcher::Quic`、冒号端口段、`no-resolve` 语义、裸 IPv6 端口防护与 DNS 页 `兜底 MATCH/FINAL` 状态同步。

### 🛠️ 性能、并发安全与工程化加固（#27 / #28 高收益项）
- **SQLite 分片并发与索引代次保护**（`db/mod.rs`, `node_index.rs`, `nodes.rs`, `stats.rs`）：新增 `node_index_epoch` 单调代次防重建并发写入漂移、任意分片扫描失败拒写并回退全扫；`open_node_pool_if_exists` 与换名阶段纳入同源 `open_lock` 串行防止误建空库；对齐统计分组 SQL 过滤、清理死代码并收敛热路径锁定。
- **测速取消竞态与 FFI 边界**（`speedtest/mod.rs`, `ffi.rs`, `gui/mod.rs`）：查库等待期之前即注册 `run_cancel` 防止用户点"停止测速"被吞；为单节点测速补齐互斥守卫；`vpn_compile_config` 统一 `ffi_catch`、`serde_json` 错误转义、区分 `NULL` 与非法 UTF-8 `options_json` 并拦截至 `\0` 错误响应。
- **Windows 安装脚本与 Geo 目录清理**（`installer/vproxy.iss`, `geo.rs`, `Cargo.toml`）：`InitializeSetup` 预缓存旧安装目录、`PrepareToInstall` 在文件占用检测前按目录前缀精确释放进程并拒绝盘符根目录；移除 Geo 同步额外新建冗余 `vp_core` 目录的逻辑；对齐 `VP-Core` 兜底标签至 `v1.7.21`。

---

# 🚀 VProxy v1.17.22 发布说明 / Release Notes

🎉 **VProxy v1.17.22** 正式发布！本版本彻底解决 **VP-Core 测速延迟显著高于 Mihomo 及批量测速偶发全超时的问题**（[#13](https://github.com/mateo-ki/vp_core/issues/13)），并同步升级 **VP-Core v1.7.20 兜底版本标签**。

### ⚡ VP-Core 批量测速与延迟对齐修复（`proxy_probe.rs`, `proxy/adapter.rs`, `constants/proxy.rs`）
- **开启 `unified-delay` 并注入内置 UDP DNS**：`build_vpcore_probe_config` 显式下发 `"unified-delay": true`、`"default-nameserver"` 与 `"proxy-server-nameserver"`，配合 VP-Core `v1.7.20` 消除冷建连握手放大及宿主 TUN Fake-IP（`198.18.x.x`）导致的域名节点全超时。
- **收紧批大小与动态批超时预算**：`VpCoreAdapter::batch_size()` 与 `VPCORE_MAX_BATCH_SIZE` 对齐为 `64`（匹配 `vpcore test` 内部 32 并发）；`vpcore_batch_budget` 按节点波次动态计算超时，避免常驻内核大批量任务被 `60s` 硬超时整批误杀。
- **并发隔离、冷隧道拆批与坏节点二分隔离**：`vpcore_batch_concurrency` 严格对齐许可上限并从 `network_limit` 获取并发配额；将普通节点与 WireGuard/QUIC 等冷隧道节点拆批；单节点畸形配置自动二分隔离并立即透传内核致命启动错误；修复链式测速 `chain_entry` 先清洗再调整参数。
- **同步 VP-Core 兜底标签至 `v1.7.20`**：衔接上游 VP-Core `v1.7.20`（新增 `unified-delay` Keep-Alive 暖连接测速、修复 `vpcore test` 跳过节点 DNS 解析与 `ipv6: true` 单栈回落、过滤 Fake-IP 黑洞及信号量排队超时隔离）。

---

# 🚀 VProxy v1.17.21 发布说明 / Release Notes

🎉 **VProxy v1.17.21** 正式发布！本版本修复 **稳定更新通道因旧版接口滞后导致检测不到新版本**、完善 **纯 IPv6 WireGuard 编译/测速链路并修复 YouTube 等大页面停顿**，同时加速测试与发布自动化流程，并同步升级 **VP-Core v1.7.19 兜底版本标签**。

### ⚡ 纯 IPv6 WireGuard 与测速适配（`proxy/compiler/vp_core.rs`, `proxy_probe.rs`, `constants/proxy.rs`）
- **纯 IPv6 WireGuard DoH 与策略隔离**：当全部或部分出站为纯 IPv6 隧道时，仅在非直连模式下将境外 `#PROXY` DoH 映射/补充为 Cloudflare/Google IPv6 字面量地址（保留原 `#DIRECT` 等显式 detour，非隧道节点仅 `ip-version: ipv6-only` 触发出站 IPv6 DoH 改写）；同时保留 `dns.google` → `https://[2001:4860:4860::8888]/dns-query#PROXY` 映射。
- **`vpcore test` 测速配置增强**：`build_vpcore_probe_config` 补齐顶层 `"ipv6": true` 开关并为 WireGuard/MASQUE/QUIC/链式探测提供 5s 冷启动超时下限与对应批量预算。
- **同步 VP-Core 兜底标签至 `v1.7.19`**：衔接上游 VP-Core `v1.7.19`（升级 `smoltcp` 0.12 修复主动建连缺失 TCP SACK、扩大乱序重组窗口至 32 段、修复 `vp-dns` `JoinSet` 并发重入递归并上调查询超时至 `5s`，解决纯 IPv6 WireGuard 加载 YouTube 卡死）。

### 🔄 更新检测与发布流程修复（`app_update.rs`, `.github/workflows/windows.yml`）
- **全通道 semver 择高检出更新**：`UpdateChannel::Stable` 与 `Insider` 统一拉取 `/releases?per_page=30`（及 Atom 回退）按语义化版本择高（稳定通道跳过 draft/prerelease），不再受 GitHub `/releases/latest` 延迟或热修标签排序干扰；同步优化 `windows.yml` 发布转正命令（`gh release edit --prerelease=false --latest`）。
- **测试隔离加固**：将多节点并发测速回环测试切至 `127.0.0.1`、隔离修改宿主机 WinINet 代理状态的单元测试，消除 `cargo test` 对本机网络的副作用。

---

# 🚀 VProxy v1.17.20 发布说明 / Release Notes

🎉 **VProxy v1.17.20** 正式发布！本版本新增 **原生 WireGuard `.conf`（`[Interface]` / `[Peer]`）导入与剪贴板识别**，补齐 **纯 IPv6 WireGuard 与 `ip-version` 编译归一化**，修复部分环境下 `geosite.dat` 空/半截文件误伤分流测试的缺陷，并同步升级 **VP-Core v1.7.18 兜底版本标签**。

### ⚡ WireGuard `.conf` 导入与纯 IPv6 兼容（`parser/wireguard.rs`, `proxy/compiler/vp_core.rs`, `export.rs`, `gui/paste.rs`）
- **原生 `.conf` INI 导入支持**：支持通过订阅导入、本地 `.conf` 文件选择及剪贴板直接粘贴 `[Interface]` / `[Peer]` 格式配置（含纯 IPv6 `Address`、`PersistentKeepalive`、`MTU`、`AllowedIPs`、[IPv6]`Endpoint` 与 AmneziaWG 参数），导出分享链接保留 `ipv6` 地址。
- **VP-Core 纯 IPv6 & `ip-version` 编译器归一化**：`VpCoreCompiler` 自动拆分数组/逗号形态 `ip` / `address` / `ipv6` 为标量 `ip` 与 `ipv6`、合并 `ip-version` 别名，并为含 `ipv6` / `ip-version: ipv6` 的 WireGuard 节点启用 `1280` MTU 钳制。
- **同步 VP-Core 兜底标签至 `v1.7.18`**：衔接上游 VP-Core `v1.7.18`（完整支持仅含 `ipv6` 的 WireGuard 隧道、`ip-version` 解析策略与 `update_timers` 握手重传，经 Route64 真网验证通过）。

### 🛡️ GeoData 与测试稳定性（`geo.rs`）
- `find_geo_dat_file_in` / `dat_has_category` 自动忽略 0 字节或未达 `MIN_GEOSITE_BYTES` / `MIN_GEOIP_BYTES` 的半截词库文件并回退默认放行。

---

# 🚀 VProxy v1.17.19 发布说明 / Release Notes

🎉 **VProxy v1.17.19** 正式发布！本版本修复 **规则模式（TUN / TUN + 系统代理）下 VP-Core 与公网 `IP-CIDR` 规则触发的国内 DNS 泄露**，并同步升级 **VP-Core v1.7.17 兜底版本标签**。

### 🔒 规则模式 DNS 防泄露修复（`proxy/ir/lower.rs`, `proxy/compiler/vp_core.rs`, `constants/proxy.rs`）
- **公网 `IP-CIDR` 规则自动附加 `,no-resolve`**：`convert_matcher` 对所有 `RuleMatcher::IpCidr`（不再仅限私有网段）统一启用 `no_resolve = true`，防止 Telegram / 自定义 `IP-CIDR` 等公网 IP 规则在规则模式下抢在 `GEOSITE` / `MATCH,PROXY` 前触发本地 DNS 解析。
- **VP-Core 规则模式默认启用 `respect-rules: true` + 境外 DoH `#PROXY`**：不再把 `dns.nameserver` 覆写回国内 DoH，保留 `geosite:geolocation-!cn` 并为境外 DoH（`dns.nameserver` 与 `geosite:geolocation-!cn`）固定 `#PROXY` 出站标记，即使规则表中含有 `IP-CIDR,1.1.1.1/32,DIRECT` 等直连规则，海外 DNS 仍经代理隧道解析。
- **同步 VP-Core 兜底标签至 `v1.7.17`**：衔接上游 VP-Core `v1.7.17`（原生支持 `respect-rules`、`proxy-server-nameserver` 与 `#PROXY` 出站后缀，并优化 Debug 构建体积）。

---

# 🚀 VProxy v1.17.18 发布说明 / Release Notes

🎉 **VProxy v1.17.18** 正式发布！本版本为 **VP-Core 内核解锁 Hysteria v1（`hysteria`）协议原生支持**（涵盖 `udp` 与 `wechat-video` 伪装及 `faketcp` 平滑回退），并同步升级 **VP-Core v1.7.15 兜底版本标签**。

### ⚡ 协议支持与内核协同（`kernel/mod.rs`, `proxy/compiler/vp_core.rs`, `constants/proxy.rs`）
- **VP-Core 接入 Hysteria v1（`udp` / `wechat-video`）**：将 `hysteria` / `hy` 纳入 `KernelKind::VpCore` 支持列表，不再无条件回退到 Mihomo；仅在节点明确使用 `protocol: faketcp` 时自动平滑回退至 Mihomo。
- **编译器字段归一化加固（`VpCoreCompiler`）**：自动合并 `auth-str`/`auth_str`、`ports`/`mport`，剔除 Hysteria v1 中空字符串的 `auth`/`obfs`/`obfs-password`，并将 `wechat_video` 规范化为 `wechat-video` 供内核加载。
- **同步 VP-Core 兜底标签至 `v1.7.15`**：衔接上游 VP-Core `v1.7.15`（修复混淆 Socket Waker 死锁与零速率握手拒绝、补齐 `wechat-video` 与端口跳跃出站，并新增 `Hysteria1Inbound` 服务端入站且完成与 Mihomo v1.19.35 的实测互验）。

---

# 🚀 VProxy v1.17.17 发布说明 / Release Notes

🎉 **VProxy v1.17.17** 正式发布！本版本修复 Windows 11 桌面左上角出现隐藏辅助窗口小圆点泄漏的问题（Issue `#31`）。

### 🪟 Windows 窗口渲染修复（`platform/tray.rs`, `platform/window_park.rs`）
- **过滤 winit 与 IME 辅助窗口（`#31`）**：`round_window_corners()` 不再对同线程的所有窗口无差别设置 `DWMWA_WINDOW_CORNER_PREFERENCE`（`DWMWCP_ROUND`），而是与 `window_park` 共享 `MAIN_WINDOW_CLASS`（`"Window Class"`）并校验有效窗口尺寸，彻底跳过 `Winit Thread Event Target`、`IME` 及托盘隐藏窗口，消除 Win11 DWM 给 16×16 隐藏事件窗口套圆角后在桌面左上角渲染出的“幽灵小圆点”。

---

# 🚀 VProxy v1.17.16 发布说明 / Release Notes

🎉 **VProxy v1.17.16** 正式发布！本版本修复 **Windows 开机自启注册表项异常丢失与多入口同步不一致** 缺陷，并同步升级 **VP-Core v1.7.14 兜底版本标签**（包含 VLESS / REALITY `X25519MLKEM768` 与 RSA 验签修复）。

### 🪟 Windows 开机自启可靠性修复（`platform/mod.rs`, `gui/`, `api/mod.rs`）
- **隔离 `startup_sync_e2e` 注册表测试**：修复原端到端测试直接在真实 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\VProxy` 执行写入后删除、导致本地运行 `cargo test` 会抹掉用户真实开机启动项的问题；改为在带进程 ID 隔离的临时测试键下运行并通过 RAII 自动清理。
- **补齐多入口自启状态同步与原子持久化**：
  - 将系统自启同步补全至配置文件热重载（`BgMsg::ConfigFileSynced`）、配置恢复（`BgMsg::ProfileImported`）、HTTP API（`PUT /api/settings`、`PUT /api/config-file`、`POST /api/config-file/reload`）及窗口退出保存（`on_exit`）路径；
  - 统一 `VpnApp::save` 走 `save_settings()` 状态机，确保 `on_exit` 先完成数据库与 `vproxy.yaml` 同步持久化后再更新系统自启项，防止下次启动被旧配置文件覆盖回滚；修复导入配置后 `BgMsg::Settings` 误判脏状态导致覆盖回旧设置的问题。
- **任务管理器禁用状态识别与诊断防护**：增加 `StartupApproved\Run` 禁用状态检测与 `startup.log` 写/删/告警日志记录；用户在软件内将开机自启从关切为开时自动清理 Windows 任务管理器的禁用覆盖标记；补齐 `VPROXY_DIAG` 诊断实例防护与进程内注册表同步互斥锁。

### ⚙️ 内核协同（`constants/proxy.rs`）
- **同步 VP-Core 兜底标签至 `v1.7.14`**：衔接上游 VP-Core `v1.7.14`（支持 `X25519MLKEM768` 后量子混合密钥交换，并修复 RSA 证书 `CertificateVerify` 验签导致的 VLESS / REALITY 握手失败）。

---

# 🚀 VProxy v1.17.15 发布说明 / Release Notes

🎉 **VProxy v1.17.15** 正式发布！本版本重点修复 **VLESS 多内核全链路解析、导出回环与配置编译缺陷**，同步 **VP-Core v1.7.13 兜底标签**，并恢复 **Linux / OpenWrt / macOS / Windows 全平台 Release 原子构建**。

### 🌐 VLESS 全传输层解析与多内核编译修复
- **URI 解析与误标识别（`parser/uri.rs`, `export.rs`）**：修正误标 `ss://` 到 VLESS 的大小写与 SIP002 `plugin=` 判定；大小写不敏感解析 query 参数，`encryption=""` 归为 `"none"`，非 TCP 传输（`ws` / `xhttp` / `grpc` / `h2`）自动剥除无效 `flow`；仅非空 `reality-opts` 才触发 TLS/REALITY 判定，平铺 `path`/`host`/`mode`/`extra` 合并进不完整传输块，无 `http-opts` 的 `network: http` 归一化为 `h2`；清理空字符串 `ech` 字段残留，分享链接回环补全 `xhttp-opts.extra`、`ech`/`ech-opts`、`allowInsecure=1` 与 IPv6 `[...]` 包裹。
- **Xray / Sing-box / VP-Core 编译器对齐（`proxy/compiler/`）**：过滤空白字符串避免空 `"pbk": ""` 触发 REALITY 误判，按 `network`/`net` 识别传输层避免 `"type": "vless"` 串扰；`XrayCompiler` 与 `SingBoxCompiler` 补齐 `h2`/`http`/`http-opts` 及逗号分隔 `alpn`，`SingBoxCompiler` 显式校验 `encryption` / 传输层 / `packet_encoding` 与 REALITY 非空公钥；`VpCoreCompiler` 保留非空别名、整数 `short-id` 转字符串并对带特殊字符嵌套键自动加引号。
- **测速预检与 XHTTP 选核对齐（`proxy_probe.rs`, `kernel/mod.rs`, `gui/mod.rs`）**：VP-Core 批量测速先规整再筛选单节点，`xhttp` 节点在缺少 VP-Core 时避免误选或误回 fallback 到 Sing-box，GUI 启动缺核预检读取完整节点配置后再弹窗提示。

### ⚙️ 内核协同与多平台 CI / Release 加固
- **同步 VP-Core 兜底版本标签至 `v1.7.13`（`constants/proxy.rs`）**：衔接上游 VP-Core `v1.7.13`（新增 `.vp` 具名多用户、`IN-USER` 规则与 `vmess`/`vless`/`trojan`/`tls-mux` 按用户选路）。
- **macOS / Linux / OpenWrt 构建与 Release 汇总加固（`.github/workflows/`, `system_proxy/terminal.rs`, `gui/window.rs`）**：修复 macOS 非测试 release 构建 `is_ours` 未定义与无边框标题栏 `dead_code` 告警；各平台 Release 创建增加 `gh release upload --clobber` 防并发竞态，Windows `installer` 补齐前置依赖与 70 分钟汇总等待并校验 `.sha256` 及 OpenWrt `musl` 包完整落盘。

---

# 🚀 VProxy v1.17.14 发布说明 / Release Notes

🎉 **VProxy v1.17.14** 正式发布！本版本集中落地 **全链路安全加固、数据库与编译器一致性修复、多平台发布原子性治理**，并解决 **策略组抽屉地区节点过滤不可见** 与 **底栏卡片悬停说明** 等实测反馈问题（对应修复/覆盖 GitHub Issues `#22` / `#23` / `#24` / `#25` / `#26` / `#29`）：

### 🔐 安全与更新信任链加固 (`#22` `#23`)
- **收敛凭据暴露面**：HTTP API 查询串 `?token=` 限缩至精准导出/探针路径（拦截 `/api/nodes/{id}` 凭据读取）、实行常量时间校验并拒绝空令牌及无令牌非本机监听；含查询参数、`#` 片段或 `userinfo@` 的订阅 URL 禁用第三方公开镜像竞速，统一脱敏日志与更新通道标签里的订阅/代理凭据；桌面端仅读取应用专属 `VPROXY_GITHUB_TOKEN`。
- **OpenWrt 安全基线升级**：默认改监听 `127.0.0.1:8080`，首次启动自动生成随机令牌并以 `0600` 保存至 UCI，改经 `procd_set_param env VPROXY_API_TOKEN` 注入而非命令行参数暴露，关闭核心转储（`core="0"`）。
- **内核与自更新校验加固**：`Official` 官方直连源移除隐式镜像回退；本地内核导入自动核对最新/历史/兜底官方及 `.sha256` 摘要，默认拒绝未校验包；压缩包解压增加条目数、单条目/总体积与压缩比限额，跳过目录条目并拒符号链接/重复条目；`geoip.dat` / `geosite.dat` / `wintun.dll` 纳入暂存隔离与原子回滚事务；`.release-cache` 增加 24h TTL 且按 tag 安装优先联网查询；应用自更新下载写入 `.sha256` 回执并在启动安装器前复验，移除 macOS `xattr -d com.apple.quarantine`。

### 🗄️ 数据一致性、编译器诊断与热重载统一 (`#24`)
- **分片崩溃恢复与凭据唯一约束**：启动扫描按需从 `.bak` 恢复缺失分片再清 `.tmp`/`.bak`；新增按源串行写锁并在替换前 checkpoint/清理 `-wal`/`-shm`；`nodes` 表唯一键升级为含 `fingerprint`（兼容旧库无损迁移与真实指纹回填），同步通过 `RETURNING id` 写 `node_payloads` 且不再静默吞并清理错误。
- **编译器能力校准与 VP-DSL 完善**：`BackendCompiler::validate` 按小写校验 `GeoSite` 并在 `SingBoxCompiler` 遇未预置分类时直接报错防悬空 `rule_set`；`VpCoreCompiler::compile_vp_dsl` 实现完整字符串转义、递归展开嵌套对象（如 `ws-opts.headers`）并正确解析尾部 `no-resolve` / `src` 选项；模式热切换兜底复用统一暂存→热重载→原子提交/回滚路径。

### 🎯 界面体验、调度自愈与 CI/Release 原子性 (`#25` `#26` `#29`)
- **策略组抽屉地区过滤修复 & 底栏五卡白话悬停说明**：修复 `手动指定 -> 美国` 等地区筛选受分片兜底截断影响导致节点不可见的问题，补齐 `GB`/`DE` 地区归一化；为系统代理、终端代理、端口代理、局域网代理、TUN 模式五张底栏卡片补全白话悬停提示并解耦窄窗悬停与抽屉点击区。
- **调度器、托盘退出与剪贴板后台化**：`Scheduler` 增 RAII `RunningGuard`、`watch` 停机信号及拉取/测速失败指数退避；`TaskTracker` 支持锁中毒恢复并只淘汰已完成任务；Linux `gsettings` 逐条校验退出码与转义；`TrayHandle::shutdown_and_wait` 与正常窗口关闭流程替代裸 `process::exit(0)`；剪贴板 Clash/规则解析移入后台线程池并加并发防重入。
- **多平台 CI 与 Release 门控**：GitHub Actions 权限收敛至 job 级、`checkout` 关闭凭据保留、`cargo --locked` 与测试前置门全开，并在 `finalize-release` 确认 Windows / Linux / macOS / OpenWrt 必需资产到齐后再转正 `Latest`。

---

# 🚀 VProxy v1.17.13 发布说明 / Release Notes

🎉 **VProxy v1.17.13** 正式发布！本版本集中修复 **故障自动切换长期失灵/卡死、智能分流内置规则界面不可见** 以及 **双击节点卡片后状态栏与实际出口/选中高亮不同步** 等高频核心问题：

### 🔁 故障自动切换全链路自愈加固
- **修复死节点永久卡死与假通误判**：`Router` 新增断路器强制拉黑（`open_breaker`）与全黑名单自愈重置（`reset_all_breakers`），即使启用 `url_test` 时端到端探测触发熔断也会立即挑选并切换真实替补节点（不再困在 `VP-Core lazy: true` 或全员失效状态）；
- **统一真实代理探活 (`probe_backup_candidates`)**：运行中控制器可用时优先通过 `/proxies/{name}/delay` 探活（绕过 TUN 路由回环并正确兼容 Hysteria2 / TUIC / WireGuard 等 UDP 协议）；非 TUN 模式下对未覆盖候选拉起临时内核做真实 204 握手复检，TUN 模式下避免外发裸 TCP 被死网卡劫持；同时修复 `active_failover_node()`、探测代际序号失效与策略组热切失败链式顺延。

### 📋 智能分流内置规则可见与默认规则载入恢复
- **默认展示后台自动生效的内置智能规则**：在 `RoutingMode::Rule` / `ChinaDirect` / `GfwList` 模式下新增可折叠内置规则清单卡片，展示防 DNS 污染规则、内置分流规则与兜底 `MATCH` 规则，标明已被上方自定义规则覆写的条目并提供「+ 例外」快捷入口；
- **恢复「载入默认规则」入口**：自定义例外为空时可直接载入当前模式对应的推荐/GFW 规则进行逐条修改，非空时走覆盖确认弹窗。

### 🎯 节点卡片双击切换与状态高亮同步修复
- **策略组抽屉 (`PROXY` / `全部` / 自动调度组) 切换修复**：移除无条件预写「已切换出口至 …」逻辑；目标节点不在 `group.members` 或组类型为自动调度时，通用组自动回落至 `switch_proxy_node` 完成真实切换，非通用自动调度组则诚实提示不支持手动指定且不篡改 `selected_proxy_node_id`；`PROXY.now == "自动选择"` 时通过 `kernel_egress_name()` 解析高亮实际活动节点；
- **内核热切失败回滚与 `url_test` 去重同步**：`select_kernel_member` 不再把内核 `400` 响应（`proxy not exist` / `Selector update error`）伪报为成功，失败时立即回滚 `group.now` 并重新拉取策略组；修复 `proxy_nodes` 与 `nodes` 合并判定同名时的 ID 重复计数 bug，并在手动切换回落整包重载时同步关闭并持久化 `url_test`（同时在手动模式下优先把选定节点排在智能策略组之前）。

---

# 🚀 VProxy v1.17.12 发布说明 / Release Notes

🎉 **VProxy v1.17.12** 正式发布！本版本全面加固 **TUN 模式全链路 DNS 防泄露机制**，并将桌面端重构为统一克制的 **「曜石雾蓝」单主色视觉体系**：

### 🛡️ TUN 模式全链路 DNS 防泄露加固
- **严格 DNS Guard 默认启用 & SMHNR 自动关闭**：`TunConfig::strict_dns_guard` 默认设为开启（并为已有配置库执行一次性平滑迁移）；Windows 管理员启动 TUN 时自动禁用智能多宿主名称解析（SMHNR），并在接管与还原物理网卡 DNS 时一并接管物理网卡残留 IPv6 DNS（使用 `Get-DnsClientServerAddress | Set-DnsClientServerAddress` 管道），探活同步覆盖 `198.18.0.2` / `172.19.0.2` / `127.0.0.1`；
- **全内核编译器 DoH / 规则防泄露对齐**：`RuleMatcher::GeoIp` 默认补齐 `no_resolve: true` 防止本地懒解析泄露；`VP-Core` 启用 `tun.strict: true` 与 `auto-detect-interface` 并移除明文上游 DNS 注入；`Mihomo` 在非直连模式下以海外 DoH 兜底并保持镜像直连策略；`Sing-box` 补全 `remote` DoH（经代理出站）、Fake-IP 规则分流与 TUN 嗅探路由。

### 🎨 全局视觉统一为「曜石雾蓝」单主色体系
- **默认主题升级为「曜石雾蓝（默认）」**：收敛深/浅两套中性底板色温（暗黑中性深石墨 `#131417 → #202228 → #272931`，浅色柔白 `#F0F2F5 → #FFFFFF`），弱化冗余硬框线，改用明度差与双层柔和光晕自然分层；
- **消除全界面 260+ 处散落硬编码配色**：仪表盘实时流图、测速表盘、状态徽标、服务状态、策略组及底部控制开关全部统一接入 `theme::*` 语义色令牌，地区与协议微标去彩虹化，主控启停大按钮与未开启开关在暗黑模式下更加克制耐看，并新增单测守卫防止硬编码回潮。

---

# 🚀 VProxy v1.17.11 发布说明 / Release Notes

🎉 **VProxy v1.17.11** 正式发布！本版本默认内核切换为原生 **VP-Core**，新增 **可切换迷你简洁模式窗口**，并集中修复 **策略组抽屉双卡选中、订阅重复拉取、内核更新文件占用回滚** 以及 **Windows / macOS / OpenWrt 打包与稳定性** 问题：

### 🎯 默认内核切换至 VP-Core & 缺失内核即点即下
- **默认内核与测速引擎全面切至 `VP-Core`**：`KernelPreference::default()`、代理默认配置、测速管线、API / 调度器以及无内核自动准备流程默认统一优先使用原生 `VP-Core`（已显式保存其它内核偏好的历史配置不受影响）；
- **缺失内核下拉提示与状态栏/简洁模式进度同步**：运行内核与测速内核下拉列表清晰标注未安装内核，选中未下载内核立即自动拉取并在底部状态栏（以及简洁模式顶部提示条）实时展示下载进度；内核热更新回滚逻辑接入 Windows `os error 32` 文件占用重试机制。

### 🧩 简洁模式小窗、策略组抽屉与 UI 细节打磨
- **新增「简洁模式 / 高级模式」双视图一键切换**（默认高级模式）：标题栏模式切换胶囊支持无感缩放与窗口尺寸/最大化状态记忆，简洁小窗保留「开启/关闭代理」「测速全部」与内嵌可搜索节点列表，并修复高缩放窄窗按钮宽度、长节点名遮挡协议徽章及停止中状态文案问题；
- **修复策略组抽屉选中节点时出现两张卡片同时高亮**：统一按唯一 `node.id` 锁定抽屉与代理节点列表中的活动出口，去掉抽屉内与活动卡片撞色的第二重 `focused` 蓝框，并对候选池按 ID 去重；
- **排版与设置交互一致性提升**：修复「外观设置」字体缩放滑杆刻度对齐问题，补充异步保存并发挂起标记 `settings_resave_pending` 防止快速切模式或拨动滑杆时状态弹回，合并订阅拉取结果页冗余列表。

### 🔧 订阅防重拉取 & 跨平台打包与发版增强
- **彻底解决订阅重复拉取**：`fetch_all` 部分源直连失败时仅对失败源走代理补拉（不再整批重拉已成功订阅），同时为 `save_source_form`、`fetch_one`、`fetch_all`、`discover_gists` 与后台调度器补全并发防重守卫；
- **Windows / macOS / Linux / OpenWrt 全平台加固**：Windows AMD 显卡默认优先 Direct3D 12 + `Fifo` 垂直同步以防无边框闪烁，卸载程序支持退出运行实例与清理 `data/` 目录；macOS 补齐 DMG 自动更新识别、Terminal Proxy Shell 配置文件防误清空保护与 Homebrew Cask 描述；OpenWrt 修复 `.apk` `depends` 空格分隔格式；GitHub Release 页面新增 **Download based on your OS:** 多平台徽章下载表。

---

# 🚀 VProxy v1.17.10 发布说明 / Release Notes

🎉 **VProxy v1.17.10** 正式发布！本版本重点解决 **AnyTLS 节点测速大面积 `-1` 误杀**、重绘控制台 **「实时流量」上下镜像渐变面积波形图**，并落地 **统一主配置文件（`data/vproxy.yaml`）、节点池真 SQL 分页、托盘内存释放与历史残留存储清理** 等底层稳定性优化：

### ⚡ AnyTLS 测速修复与全链路链接兼容
- **修复 Mihomo 下大量可用 AnyTLS 节点被 `tcp_prefilter` 误判为 `-1`**：在 `Standard` 模式下将 TCP 预筛超时由 `timeout_ms / 3`（默认 `1166ms`，低于单次 Windows SYN 重传 + 跨境握手耗时）放宽至 `timeout_ms * 2 / 3`（`2000–4000ms`），并发 DNS 预解析超时提升至 `3500ms`，同时保留二阶段死节点拦截与私网保护；
- **完善 AnyTLS 配置归一化与 `anytls://` URI 导入导出**：修复字符串形式 `alpn` 导致 `mihomo -t` 报错 `is not a slice` 的问题，补齐 `skip-cert-verify`、`fp` → `client-fingerprint`、`sni` 别名及 Sing-box 嵌套 `tls` 对象展平；新增 `anytls://` 分享链接解析与导出重建（支持 IPv6 地址括号规范化及含冒号密码）。

### 📊 控制台「实时流量」镜像波形与界面打磨
- **重绘「实时流量」为上下镜像渐变面积波形图**：以中心零轴上下镜像展示蓝色下载波与绿色上传波，搭配虚线参考刻度；采用平方根振幅压缩与单调 `smoothstep` 插值消除 Catmull-Rom 尖峰过冲，并支持鼠标悬停竖向准星精确读取历史下载/上传速率；
- **视觉与排版对齐优化**：修复控制台「下载 / 上传」起始水平对齐，将「流量排行」按总流量从大到小倒序排列，左侧栏展开菜单字号同步内容正文字体大小（`Body`）。

### 🧠 内存收敛、存储清理与统一配置文件 `vproxy.yaml`
- **节点池真分页与托盘真减负**：节点池列表与全库检索改为跨分库 SQL Top-K 分页，`proxy_nodes` 候选上限收敛为 200 条；最小化/停放托盘时释放瞬态界面节点列表缓存、淘汰闲置分库连接池并触发 `mimalloc::mi_collect(true)` 归还空页，隐藏期间暂停后台轮询；限制长期运行的连接/域名/规则统计映射表规模；
- **存储清理与目录瘦身**：启动、删除订阅及「存储清理」面板自动扫描并清理已退出的 `data/run/proxy-*` / `val-*` 僵尸目录、历史 `kernels/*.backup*` / 安装残留压缩包（自动识别活跃进程 `.owner.pid` 防误删）；同步修复 Windows 安装程序同目录覆盖安装时误删 `unins000.exe` 卸载程序的问题；
- **统一主配置文件 `data/vproxy.yaml`**：支持人类或 AI 直接读写单份 YAML/JSON 调整 `routing` / `settings` / `sources` / `custom_nodes`（支持局部补丁与按节点名/ID 绑定），2 秒后台热监听自动生效并与 GUI / HTTP API（`/api/config-file`）双向同步；新增 [front-back-separation-rfc.md](docs/front-back-separation-rfc.md) 记录前后台分离评估基线；同步强化 Hysteria 端口跳跃校验与多实例启动护卫。

---

# 🚀 VProxy v1.17.9 发布说明 / Release Notes

🎉 **VProxy v1.17.9** 正式发布！本版本集中修复 **切换节点后服务状态假超时、分流规则弹窗最小化卡死** 与 **未匹配规则实时清理** 等高频体验问题，并同步优化 **GitHub Actions 多平台并发发布流水线**：

### 🌐 服务状态与节点切换稳定性提升
- **彻底解决切换节点后「服务状态」全部变成超时的假象**：修复 `switch_proxy_node` 与 `select_kernel_member` 在异步切换尚未完成前抢跑触发探测的问题，改为待 `ProxySwitchDone` / `KernelGroupSwitched`（或 `RoutingModeSwitched`）确认切换完毕后再发起重测；
- **连接池隔离与代际防覆盖**：为 `service_check_client` 禁用空闲 keep-alive 复用（`pool_max_idle_per_host(0)`）并在切换时重置客户端，同时引入探测代际序号 `service_check_seq`，自动丢弃切节点前的旧在途超时结果。

### 🛡️ 网络连接与 DNS 审计、自定义规则交互增强
- **未匹配规则记忆与热清理闭环**：在「网络连接与 DNS 审计」的「筛选未匹配规则」中记住最近刚断开的 `MATCH/FINAL` 连接（支持清空已断开记录）；在「➕ 规则」或「添加自定义规则」保存并热生效后，自动断开对应旧 `MATCH` 长连接并过滤已覆盖的历史条目，不再继续滞留未匹配列表；移除「DNS 记录」顶部多余的分组标签栏。
- **修复「添加自定义规则」弹窗布局与最小化卡死**：将遮罩严格分离至 `Order::Foreground`（支持点击遮罩关闭）且弹框本体保持在 `Order::Tooltip`，并在窗口最小化时跳过抽屉与弹窗帧渲染，避免还原后遮罩反压导致全界面不可点；重构弹窗为等宽对齐的表单布局。

### ⚙️ 构建与发布流水线加速
- **GitHub Actions 全平台提速**：引入 `prepare-release` 前置并行创建 Release 消除跨平台数百秒空等，启用 `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16`，macOS 拆为 `arm64` / `x86_64` 并发矩阵并恢复缓存，Linux 改用预编译 `cargo-deb` / `cargo-generate-rpm`，并添加 `paths-ignore` 与并发取消策略。

---

# 🚀 VProxy v1.17.8 发布说明 / Release Notes

🎉 **VProxy v1.17.8** 正式发布！本版本重点打通 **链式代理测速闭环**、修复 **软件流量统计进程缺失与 CDN 优选节点国家误判**，并完成 **控制台、分流规则、节点池、订阅源、流量排行与路由跟踪全链路界面精简重构**：

### 🔗 链式代理测速闭环与 Anycast CDN 节点归属校准
- **测速链路与运行时完全一致**：开启「链式代理」后，批量并发测速（Mihomo / VP-Core / 通用代理探活）与单节点延迟/下载实测（含 HTTP API 入口）均自动经 `前置中继 ➔ 目标节点` 双跳出站测速，上传与下载实测采样时长统一对齐为 **3.6 秒**；
- **修复 CDN / 优选 IP 节点国家被误标成美国**：新增 `is_anycast_cdn_org` 识别 Cloudflare / Fastly / Akamai 等 Anycast CDN 前端，`BgMsg::IpRisk` 不再以 CDN 注册国 (`US`) 覆盖节点真实国家并自动纠偏历史误标；`lookup_egress` 针对 CDN 出口补充查验 `/cdn-cgi/trace` 边缘机房国家 (`loc`)，并在 `BgMsg::IpEgress` 成功时将真实出口国家同步持久化至数据库与内存视图。

### 📊 进程级软件流量统计与排行稳定排版
- **软件流量统计进程补全**：Mihomo 编译启用 `find-process-mode: always`，Windows 新增 `GetExtendedTcpTable` / `GetExtendedUdpTable` 本地 socket 到进程名映射，配合连接进程缓存与空占位符规范化（`"-"` → `"未知进程"`），解决软件流量统计名称缺失问题；
- **排行列表防挤出与防切字**：抽象 `traffic_row_shell` 固定左右分栏边界，对左侧连接数/速率/累计流量摘要开启自动省略截断，确保实时速率波动时右侧进度条、占比与总流量始终稳固贴右且不裁切文字。

### 🎨 控制台与管理页全链路极简重构
- **控制台重排**：底部状态栏移除「网络检测」、将「出站模式」移至「测速全部」左侧改为上拉选择（仅显示当前选中模式）；「链式代理」卡片与「分流规则」卡片齐高；底部 5 张代理控制卡统一展示圆角图标、「端口代理」支持点击打开独立右侧抽屉（`DashboardDrawer::PortMappings`），按「终端+端口+局域网 == 服务状态+分流规则」、「系统+TUN == 链式代理+策略组」对齐列宽并修复文本开关重叠；
- **分流规则 / 节点池 / 订阅源 / 路由跟踪精简**：分流规则整合为单卡单行模式切换 +「表格 / 文本框」双视图，「+ 添加规则」独立为 `Order::Tooltip` 弹框；节点池精简为「搜索+状态+操作」与「协议/订阅源/地区/排序」两行及底部分页栏，修复筛选胶囊对比度；订阅源顶部操作与筛选条件统一包裹进圆角卡片并将次要工具收进双下拉菜单；侧边栏移除「扩展功能」，将「隐私安全」与「插件商店」并入「系统设置」；路由跟踪四步链路文案全面压缩精简。

---

# 🚀 VProxy v1.17.7 发布说明 / Release Notes

🎉 **VProxy v1.17.7** 正式发布！本版本集中修复 **macOS / 纯端口模式下 Xray 误回退、macOS 系统代理权限弹窗与排除列表配置** 等核心使用体验问题，补齐 **应用与内核双路实时日志同步**，并完成 **GUI 视图模型 / 动作模块解耦与视觉打磨**：

### 🔧 内核选路与 macOS 系统代理修复
- **修复 Xray 在「关闭系统代理 + 关闭 TUN（纯端口模式）」下误报 TUN 不支持而回退 Mihomo**：调整 `allow_xray` 判据为 `!mode.has_tun()`，并同步收紧 `XrayCompiler` 对 `ProxyMode::Both` 的校验，让 `vless + reality` 等场景在纯端口模式稳定由 Xray 直出；
- **修复 macOS `networksetup` 报 `exit status: 14: Command requires admin privileges`**：未开启特权时保持静默执行；当系统要求管理员权限时，将设置/恢复系统代理及绕过域名的多条 `networksetup` 命令合并为单次 `osascript` 授权提示执行，且在回滚前先做只读查询核对是否真的改动过设置，避免未修改却弹出第二次授权框或误报「恢复原设置也失败」。

### 🌐 全局「排除列表 / 绕过地址 (Bypass)」三层联动
- **网络设置抽屉直达配置**：在「网络设置」补充「纯端口模式」切换胶囊，并新增 **排除列表 / 绕过地址 (Bypass)** 编辑区与「恢复默认内网排除」按钮（默认含 `192.168.0.0/16`、`10.0.0.0/8`、`172.16.0.0/12`、`localhost`、`*.local` 等）；
- **系统代理 / TUN / 内核规则全链路同步**：启用系统代理时同步写入 Windows `ProxyOverride`（含 WinINet 二进制连接配置）、macOS `-setproxybypassdomains`（退出时完整还原原列表）与 Linux `ignore-hosts`（退出时还原）；TUN 模式下同步下发 `route-exclude-address` / `route_exclude_address` 至 Mihomo、VP-Core、Meow 与 Sing-box；用户自定义新增排除项亦注入高优先级 `DIRECT` 规则，全内核通用。

### 📋 实时全量日志与界面架构优化
- **实时同步与完整留痕**：重构 `DashboardDrawer::Logs` 抽屉轮询与定时重绘，打开即拉取、运行与停止态均每秒实时同步，并打通 macOS (`open`) / Linux (`xdg-open`)「打开日志目录」；新增内存环形 `tracing` 日志层（`RingLogMakeWriter`）并在内核停止/启动失败清理前缓存输出尾部，按独立预算同时展示「应用运行日志」与「内核输出日志」；
- **GUI 模块解耦与视觉统一**：抽离 `actions_kernel`、`actions_sources` 及 `settings_vm` / `ip_risk_vm` / `rule_hits_vm` 视图模型，统一按钮/节点卡质感，并在 `ProxyMode::Both` 下完整展示 TUN 参数区。

---

# 🚀 VProxy v1.17.6 发布说明 / Release Notes

🎉 **VProxy v1.17.6** 正式发布！本版本重点根治 **新机弱网下 Geo 规则下载慢导致 VP-Core 内核启动卡死** 问题，引入 **TUN 严格 DNS 守卫 / AmneziaWG / WARP 优选扫描 / 链式隧道自适应** 等底层能力，并打磨 **快捷规则热重载与规则命中明细展示**：

### 🚀 VP-Core 与 Geo 分流库无阻塞极速启动
- **去掉内核阻塞拉取地址**：`vp_core` 编译器不再往配置里写入会触发内核启动期同步下载的 `geosite-url` / `geoip-url`；即使新电脑尚未备好 `.dat` 库，VP-Core 也可在 0.5 秒内优雅跳过缺失规则先行监听端口；
- **多镜像阶梯对冲 + 流式断流检测**：`src/geo.rs` 补全 `ghfast.top` 等镜像并改为分块读取（短 TTFB、断流即切、唯一 `.part-<uuid>` 临时文件原子落盘），启动期收口至统一的 **10 秒预算**，不再串行等待或卡死 `runtime` 状态锁；
- **代理就绪后后台补全与热重载**：若弱网未能在启动窗口下完规则库，内核先照常拉起代理，随后后台通过已就绪的本地混合端口走代理补全并硬链接同步至全部内核目录，加锁串行化后自动触发热重载生效。

### 🛡️ TUN 严格 DNS 守卫与网络稳定性强化
- **Windows TUN 可选严格 DNS 守卫**：支持 `strict_dns_guard`（`src/platform/dns_guard.rs`）与物理网卡 IPv6 RA/RDNSS 旁路泄露体检巡检——启动前持久化物理网卡原 DNS 快照并重指至 `198.18.0.2`，经 UDP/53 探活验证不通则自动回滚，退出或异常恢复时按快照精准还原；
- **系统代理死快照与漂移防互斥守护**：还原系统代理前再次过滤自指回环端口，防止遗留死代理；检测到系统代理被关闭时提示而不强行覆盖用户意愿，被其他工具篡改端口时自动写回限制最多连续 2 次以防死循环。

### 📡 AmneziaWG、WARP 优选与链式/测速优化
- **AmneziaWG（`awg://`）解析导出与链式隧道适配**：支持解析与重建带 `jc/jmin/jmax/s1/s2/h1-h4` 混淆参数的 `awg://` 节点（映射到 `amnezia-wg-option`）；嵌套 WireGuard / MASQUE 链式代理自动错开冲突内网 IP（如双 `172.16.0.2` → 内层 `172.16.0.3`）并下调内层 MTU 避免分片卡死；
- **WARP UDP Endpoint 并发优选**：`warp://native` 注册新增基于无权限 QUIC Version-Negotiation 的 UDP RTT 扫描与 6 小时本地缓存，自动把最低延迟接入点排在前面；
- **测速与冷启动改善**：WireGuard / AWG / MASQUE / Hysteria / TUIC 等 UDP/QUIC 节点在 HTTP 204 测速前自动通过 SOCKS5 纯 IP 拨号预热，并将用户指定的首选测速内核排在首位先测。

### 🎛️ 规则与连接界面打磨
- **连接列表快捷加规则支持热重载**：在「网络连接与 DNS 审计」列表直接快速添加规则时，同步更新规则文本、模板配置并实时热重载到运行中内核；
- **规则命中明细聚合计数与视觉优化**：规则命中表展开箭头改用清晰矢量三角，按「目标 + 端口 + 进程 + 协议」合并重复连接并展示 `×N` 次数与本轮摘要，移除展开区易引起歧义的 DNS 分组跳转按钮。

---

# 🚀 VProxy v1.17.5 发布说明 / Release Notes

🎉 **VProxy v1.17.5** 正式发布！本版本重点集成 **DNS 防泄露全栈治理与 Windows 智能多宿主防护**、**「路由与 DNS 链路追踪」单屏重构与控制台快捷入口**、**原生 `warp://native` MASQUE 采集**，并对 **VP-Core 蛇形配置冲突去重**、**规则命中/DNS 监控过滤** 及 **设置/关于界面细节** 进行了打磨：

### 🛡️ DNS 防泄露治理与智能多宿主防护
- **网络体检 DNS 静态审计与系统防护**：吸收 DNSnitch 规则与解析审计思路，在网络体检弹窗集成 `audit_dns_config` 静态配置审计，并新增 Windows 智能多宿主名称解析检查与提权一键修复（写入 `DisableSmartNameResolution=1` 并清理缓存），防范 TUN 模式下系统向物理网卡并发发送明文 DNS 导致域名泄露；
- **纯 IP DoH 与反劫持嗅探**：内置国内与兜底 DNS 全面切换为纯 IP DoH 端点（`https://223.5.5.5/dns-query`、`120.53.53.53`、`1.1.1.1`、`8.8.8.8`），消除 DoH 域名二次递归解析隐患，并在 Mihomo 编译输出中补全 `sniffer.skip-domain`；
- **VP-Core 配置蛇形键去重**：`vp_core` 编译器新增 `dedup_alias_keys`，自动合并根配置、`tun` 与 `dns` 节的蛇形/连字符别名（如 `enhanced_mode` → `enhanced-mode`、`fake_ip_range` → `fake-ip-range`），解决覆写脚本或 YAML 与默认字段并发输出触发 `duplicate field` 报错的问题；
- **多地址探活回退**：`verify_selected_outbound_alive` 改为依次探测多组 `STARTUP_PROXY_VERIFY_URLS`，避免单一测速站偶发 504/超时导致误判节点不可用。

### 🧭 路由与 DNS 链路追踪极简重构 & 控制台快捷入口
- **控制台测速左侧快捷入口**：控制台状态栏测速按钮左侧新增路由链路入口（`Icon::Radar`），点击即可为当前选中或运行中节点打开路由追踪；
- **单屏四步链路直出**：移除冗余的 5 段 Tab 切换、双层详情卡与伪毫秒子步骤，重构为单屏直出「`1. 入站` → `2. DNS` → `3. 规则`（支持展开已比对明细）→ `4. 出口`」；
- **通俗化 DNS 诊断文案**：重写前置 IP 规则触发本地解析与 DoH 安全提示，消除晦涩倒装与重复输出，已加密 DoH 安全场景不再弹出误导性黄色告警横幅。

### 📡 原生 WARP 采集、分流/DNS 监控与界面打磨
- **`warp://native` 原生订阅采集**：采集器新增对 `warp://native` 的支持，直接调用 Cloudflare WARP 设备注册接口拉取并入库 MASQUE 节点；
- **规则命中与 DNS 记录排查增强**：规则命中表新增分组筛选、关键词过滤与点击展开最近连接明细；DNS 记录页新增按分流目标分组统计与一键过滤；
- **界面精简打磨**：系统设置「清理」分页去掉超大按钮并改为紧凑链接/图标操作；控制台状态栏精简内核偏好提示并展示回退原因；修复 `segmented_pills` 浅色模式凹槽轨道对比度，并移除「关于」页标题栏容易误导用户的 `[ 稳定版 | 预发版 ]` 切换开关。

---

# 🚀 VProxy v1.17.4 发布说明 / Release Notes

🎉 **VProxy v1.17.4** 正式发布！本版本重点新增 **当前使用节点完整快照持久化与防误删保护**、**外部代理软件共存与防打断守护**，并对 **「系统设置」、「关于」页面及全界面文案/布局** 进行了统一极简重构：

### 📌 当前使用节点持久化与防误删保护
- **完整快照兜底**：在 `MihomoConfigOptions` 中持久化 `selected_node_snapshot`，`Database` 新增 `persist_selected_node` / `clear_selected_node_if` / `resolve_selected_node`（按 ID → 跨分片指纹 → 已保存快照顺序恢复），应用重启、开机自启与切换回连不再因节点库变化而退回误选其它节点；
- **订阅刷新与清理保护**：`write_source_nodes`（覆盖与累计写入）按节点指纹继承既有节点 ID，并在上游刷新批次回传暂缺时保留当前激活节点；`delete_dead_nodes`、`prune_stale_dead_nodes`、`delete_invalid_hosts`、`dedupe_nodes` 与 `deduplicate_physical` 均自动跳过 `pinned_selection` 保护中的当前使用节点（仅在用户主动删除节点/所属订阅源或清空节点库时清除）；新增回归测试 `pinned_active_node_survives_source_refresh_speedtest_failure_and_cleanup`。

### 🛡️ 外部代理防打断守护与端口碰撞自愈
- **系统代理防篡改守护**：`auto_rearm_system_proxy` 默认开启并将 `maybe_check_proxy_drift` 巡检周期缩短至 5 秒，降低其他代理工具启停改写系统代理对当前连接的影响；
- **内部直连/本地请求隔离**：无代理订阅拉取、Geo 规则库下载、本地控制端口检查与 API 推送等内部请求统一启用 `.no_proxy()`，不随系统代理变更受阻；
- **控制器端口自动避让**：默认控制器端口被外部进程占用时通过 `allocate_fallback_controller_port` 自动改绑空闲回环端口并同步运行时状态。

### 🎨 系统设置、关于页面与全局 UI 极简重构
- **共享极简列表组件体系**：抽离 `settings_list`（`settings_group` / `settings_divider` / `settings_row` / `pill_toggle` / `segmented_pills` / `stepper_u32`），修复 `segmented_pills` 在右对齐行中的选项顺序与紧凑尺寸计算；
- **系统设置重构**：六分页（常规 / 外观 / 订阅测速 / 代理守护 / 接口 / 清理）清晰重组与去重，精简冗余提示与对比文案；
- **关于页面重构**：品牌卡新增点击版本胶囊复制与一键 `复制环境信息`；主更新流与历史版本切换状态解耦（切换/下载历史版本不再覆盖顶部更新检测结果），支持 `稳定版 | 预发版` 胶囊切换、展开历史版本列表自动加载与行内原位操作；独立出默认折叠的「本机目录」卡片（含 `复制`/`打开`）并修复垂直滚动裁剪穿透底部状态栏的问题；精简免责声明与更新日志弹窗。

---

# 🚀 VProxy v1.17.3 发布说明 / Release Notes

🎉 **VProxy v1.17.3** 正式发布！本版本集中修复 **IP 检测误改/覆盖主界面出口状态**、**活动节点与内核 `PROXY` 策略组状态不同步**，并同步接入 **VP-Core v1.7.10**（根治 AnyTLS 回压重传与明文 HTTP 代理 `502`）：

### 🔍 IP 检测完全隔离（不切节点、不串数据）
- **零切换影响主代理**：为 `BgMsg::IpRisk` 补全 `node_id` 携带字段并在 GUI 独立维护 `ip_risk_target` / `ip_risk_dialog_front` / `ip_risk_dialog_busy` / `ip_risk_dialog_error` 弹窗状态；对非当前运行中节点发起 IP 风险检测时严格走独立探测链路，**绝不调用内核切换当前运行节点**；
- **首页出口状态隔离**：`BgMsg::IpRisk` 与 `BgMsg::IpEgress` 仅在目标匹配当前运行节点（且代理处于运行状态）时更新首页出口 IP / 国家代码 / 风控状态，非运行节点的检测失败或重置不再清空首页正在显示的当前节点出口信息（新增回归测试 `ip_risk_check_on_non_running_node_never_switches_or_clobbers_active_egress`）。

### 🧭 活动节点与内核 `PROXY` 策略组双向同步
- **首页与代理页真源统一**：`ui_proxy_charts` 解析当前活动节点时在运行期优先读取 `proxy_status.node_id`，手动节点列表同步采用 `kernel_egress_name` 与 `resolve_node_by_name` 对齐；`ProxyManager` 新增 `sync_active_node`，切换节点或内核状态轮询（`BgMsg::KernelGroups`）发现内核实际出口变化时自动同步内部活动节点 ID 并刷新出口 IP 展示（带 `last_kernel_group_pick_at` 1.2s 防抖避免覆盖刚手动点选的新节点，新增回归测试 `kernel_groups_egress_change_syncs_proxy_status_node_and_refreshes_egress`）；
- **防误切与手动切回修复**：手动模式策略组抽屉中成员卡片单击仅设置面板聚焦高亮（不再触发内核切换节点，需点击「切换」/「使用」或双击启动）；修正 `switch_proxy_node` 跳过判断与通过 `select_kernel_member("PROXY", ...)` 切回时未同步更新本地活动节点的问题。

### ⚙️ VP-Core v1.7.10 同步与兜底资产对齐
- **VP-Core v1.7.10 兜底同步**：同步 `VPCORE_TAG` 至 `v1.7.10`，并对齐 Windows / Linux / macOS 三平台官方发布包的 SHA-256 校验摘要与字节数，继承上游 AnyTLS 背压防重传与 Mixed/HTTP 入站逐跳头改写修复（消除 `502 proxy-reset / UND_ERR_SOCKET`）。

---

# 🚀 VProxy v1.17.2 发布说明 / Release Notes

🎉 **VProxy v1.17.2** 正式发布！本版本重点新增 **全内核「历史版本」自由回退/下载替换**，并集中修复 **Meow 启动 `Country.mmdb` 误判污染**、**应用自更新旧缓存覆盖漂移**、**Sing-box 大体积 Releases 列表拉取截断** 与 **Windows 安装包轻量无内核分发** 等关键问题：

### 🕰️ 内核历史版本自由回退与替换
- **「历史版本」弹窗**：内核管理抽屉各内核卡片右侧新增 **「历史版本」** 入口，可实时拉取 Mihomo / Xray / Sing-box / Meow / VP-Core 官方 GitHub Releases 列表，标注「当前」「预发」、发布日期、资产名称/大小及 SHA-256 校验状态，支持选择任意历史版本一键下载替换（运行中内核自动备份旧文件并热重启切换生效）；
- **Tooltip 弹窗下拉修复 & 大响应 gzip 加速**：重构弹窗内下载方式下拉层级（`PopupKind::Tooltip` + 帧末置顶），避免被模态遮罩拦截点击；为 `reqwest` 开启 `gzip` 传输压缩并将历史列表超时放宽至 30 秒，根治 `SagerNet/sing-box` 多资产大响应体在 8 秒处被截断报 `error decoding response body` 的问题；实测五大内核历史版本均可通过默认镜像完成拉取、SHA-256 校验与版本探测。

### 🛠️ GeoIP 校验与运行自更新可靠性修复
- **Meow `Country.mmdb` 格式守护**：在 `src/geo.rs` 增加 MaxMind MMDB 魔数校验（`\xab\xcd\xefMaxMind.com`），并停止 `sync_geo_to_all_kernels` 将 V2Ray `GeoIP.dat` 错拷为 `meow/Country.mmdb` 的污染行为；启动探测失败时区分坏库与 WinTun 超时原因并给出明确提示；
- **应用自更新缓存防陈旧**：下载前校验本地已缓存安装包与远端目标摘要一致性，消除旧版安装包缓存误触发复装的问题。

### 🎨 界面布局精简与轻量打包
- **界面交互微调**：移除底部状态栏内核下载进度条，内核管理卡片改用 3px 细线条进度显示；网络设置抽屉中「运行内核」与「测速内核」合并为同一行并排展示；
- **Windows 安装包瘦身**：移除 Inno Setup 脚本中对本地 `data/kernels/*` 的默认打包，安装包体积由约 63 MB 降至约 8.9 MB，内核均在客户端内按需下载与校验管理。

---

# 🚀 VProxy v1.17.1 发布说明 / Release Notes

🎉 **VProxy v1.17.1** 正式发布！本版本重点带来 **VP-Core 原生高并发批量测速引擎与 Clash 兼容 RESTful 探针接口**、**测速全链路真实性治理（彻底清除合成延迟与估算带宽）**、**端口映射跨源防误绑与全参数语义去重**、**节点卡片聚焦高亮修复**，以及 **Windows 安装器进程清理路径精准化与打包瘦身**：

### ⚡ VP-Core 原生测速与 Clash RESTful 探针接口
- **VP-Core 高并发批量测速**：恢复设置面板中的「测速内核」偏好选择器，接入 `vpcore test --json` 原生高并发测速通道（附带进程超时守卫、临时目录 RAII 自动清理与中断 `kill_on_drop` 回收）；
- **标准 Clash / Mihomo 兼容 RESTful 探针 API**：新增 `GET /proxies`、`GET /proxies/{name}`、`GET /proxies/{name}/delay` 与批量 `POST /proxies/delay`（以及 `/api/proxies*`、`/api/nodes/{id}/delay` 别名与 CORS 预检放行），支持多阶探活（纯 TCP Ping、运行中控制器热委托、明文 HTTP/SOCKS 直通与受信号量限流的单节点内核真实 204 探针）；
- **VP-Core v1.7.9 兜底资产同步**：同步 `VPCORE_TAG` 至 `v1.7.9`，并将 Windows / Linux / macOS 三平台官方离线兜底校验摘要与字节数对齐实测发布包，消除限流兜底校验失败风险。

### 🛡️ 测速数据绝对真实化
- **拒绝一切合成估算**：彻底移除批量测速管线根据延迟公式合成吞吐带宽的逻辑，以及单节点测速与测速弹窗中 85ms 默认假延迟、正弦波模拟速率、12% 估算上传速率与假抖动计算；
- **零未代理回退**：单节点独立测速无法拉起临时测速代理或配置代理失败时立即报错中止，绝不悄然回退至本机直连测出虚假高速；HTTP API 在 `mode=real` 下内核探针失败亦严禁回退为 TCP Ping 冒充可用。

### 🔌 端口映射安全性与去重精度提升
- **跨订阅源防误绑**：为 `PortMapping` 增加 `source_id` 归属追踪；节点 ID 失效恢复改绑时优先在原订阅源内按名称找回，无 `source_id` 的历史映射仅当全库候选归属唯一订阅源时才允许自动改绑，源已删除或存在跨源同名歧义时严格标为失效，绝不跨源盗用节点；
- **全参数语义去重**：Mihomo 编译期导出端口映射节点改用 `clash_proxies_semantically_equal` 比对除 `name` 外的全部出站参数（认证凭据、加密方式、TLS/传输层等），解决同地址端口、不同密码/UUID 的多机场节点被错误合并的问题；同步修正 `IN-PORT` 规则目标映射。

### 🎨 界面交互与安装器加固
- **节点卡片选中与聚焦样式**：补全节点列表与调度抽屉节点卡片点击/双击时的聚焦态同步，明确区分「运行中活动节点」与「未运行选中聚焦节点」，恢复清晰的边框高亮与柔光阴影反馈；
- **安装器精准进程清理与打包排除**：移除安装向导初始化时按通用内核镜像名执行的全局 `taskkill`，改为在 `ssInstall` 覆写前按 `{app}\` 安装目录精确终止残留内核进程，绝不误伤用户独立运行的其他代理工具；安装包构建排除 `.backup*` / `.old*` / `.tmp*` / `.cache*` 等历史备份缓存。

---

# 🚀 VProxy v1.17.0 发布说明 / Release Notes

🎉 **VProxy v1.17.0** 正式发布！本版本为重要里程碑大版本，重点带来**核心架构升级与内核精简化**、**控制台纯净视觉重构（彻底告别双模式切换）**、**节点与订阅源工具栏 27px 几何高度与紧凑圆角全量对齐**、**运行时出站探活精度增强**，以及**依赖项特性剪裁与二进制编译深度瘦身**：

### 🛠️ 核心架构与内核选路重构
- **内核体系精简升级**：彻底移除过时的 Shoes 内核编译器与维护链路，代码库全面瘦身，软件聚焦支持工业级 5 大主流高性能代理内核：**Mihomo / Sing-box / VP-Core / Xray / Meow**；
- **智能自动选路演进**：调整协议自动选路策略，原 Shoes 偏好的 `snell` 协议平滑回退优先由工业级成熟的 Mihomo 承接，自动兜底链同步更新为 `Mihomo ↔ Sing-box → VP-Core → Meow → Xray`，网络连通更稳定；
- **测试与资产全面优化**：安装器安装/卸载脚本、内核检测与基准测试套件同步移除残留内核进程清理与配置定义，杜绝系统资源浪费。

### 🎨 控制台视觉重构与空间优化
- **告别臃肿，拥抱极简纯净**：彻底下线控制台冗余复杂的「完整模式」，全面统一为清晰直观、轻量呼吸感的现代仪表盘视图；
- **外观设置清理**：外观设置面板同步移除「控制台 UI 模式」切换选项，消除多模式维护带来的认知负担与状态割裂；
- **微距级留白精调**：
  - **链式代理卡片**：前置节点行上间距优化 +5px，避免前置/后置行与标题拥挤；
  - **出站模式卡片**：微调「规则 / 全局 / 直连」胶囊切换栏上下留白，减少 8px 冗余边距，视觉排布更协调居中。

### 📐 节点与订阅源工具栏几何统一
- **全控件 27px 几何高度基准**：节点列表与订阅源视图中的所有按钮（新建、拉取、导入/导出、测速、维护清理、Gist 发现等）、搜索框、筛选胶囊与下拉框，全面对齐 27px 统一高度与统一圆角弧度；
- **消除文字底部截断**：优化控件内边距与垂直对齐测量逻辑，彻底根治此前在特定系统缩放或字体渲染下按钮底部文字偶发微量裁切的问题；
- **状态筛选胶囊升级**：订阅源视图状态胶囊（全部 / 启用 / 停用 / 拉取失败 / 无节点）支持高亮选中态、统一内边距与无缝包裹，视觉反馈更轻快灵动。

### ⚡ 探活与连通性增强
- **直接出站探活模块升级**：增强 `proxy_probe` 探活管线，优化对冷启动延迟与多协议特征的二次校验，杜绝虚假连通；
- **简化测速内核机制**：隐藏网络设置中冗余的「测速内核」手动选择器，统一由系统按节点协议智能自动分配最佳探活内核（Mihomo / Sing-box / Xray 各展所长），杜绝因手动指定无并发探针能力的内核造成测速全部超时失效；
- **自愈守护增强**：针对异常退出的内核进程提供更具鲁棒性的清理机制，确保节点快速恢复可用。

### 📦 依赖瘦身与构建体积优化
- **依赖特性精准裁剪**：深度清理 `tokio`、`rhai`、`sqlx` 等大型基础依赖库的臃肿默认特性，按需启用异步运行时组件，消减无用宏展开与中间编译开销；
- **Release 配置升级**：优化 Release Profile 为 `opt-level = "s"` + `lto = "thin"` + `panic = "abort"`，在保障桌面端极速响应与低延迟的同时，有效收敛发布包与安装包体积。

---

# 🚀 VProxy v1.16.18 发布说明 / Release Notes

🎉 **VProxy v1.16.18** 正式发布！本版本重点带来**测速可用节点自动导出与调度抽屉筛选增强**、**出站探活冷启动与 45s 周期自愈解降级**、**端口映射失效治理与 sing-box 模式修复**，以及**内核运行中热更新全面解禁**：

### ⚡ 测速导出与调度抽屉增强
- **可用节点自动导出**：测速完成（非手动取消）后自动将连通的有效节点 (`latency_ok=1`) 导出为独立 URI 文件（落盘于 `data/exports/可用节点-<时间戳>.txt`），可直接导入其他客户端或复用于自动化脚本；
- **调度抽屉批量测速**：策略组调度抽屉筛选栏新增「⚡ 测试 (N)」按钮，支持一键针对当前筛选命中（地区/名称/订阅源）的节点发起并发测速，共享主界面进度与取消控制；
- **订阅源多重过滤**：筛选栏新增订阅源下拉（全部源 / 指定订阅源），与地区、名称筛选无缝叠加生效。

### 🛡️ 进程自愈与降级恢复机制
- **45s 周期自愈解除降级**：出站探活降级后，后台看门狗每 45 秒自动重试活性复查，节点网络抖动恢复后自动解除降级，不再需要手动重启代理；
- **出站探活冷启动重试**：针对冷启动时（冷 DNS/初次握手偏慢）探活超时的节点，自动间隔 4 秒重试一次，重试通过按运行中处理，避免冷节点被误判死；
- **杀进程与崩溃启动自愈**：检出残留指纹时保护代理配置，确保非正常杀进程或崩溃残留的系统代理在下次启动时自动恢复连接；
- **出站真实连通性二次确认**：204 探活后再向内核确认主出站真实活性，杜绝假绿。

### 🔌 端口映射失效治理与内核配置修复
- **同名节点智能改绑**：当端口映射绑定的节点 ID 变动时，自动按名称智能匹配同名最新节点并双写持久化更新；
- **失效显式标记与告警**：端口映射列表中明确显示「⚠ 失效」，映射目标未解析时跳过监听并告警，杜绝静默回落走主节点；
- **全局 Toast 提示中心**：错误提示停留 10 秒、普通提示 6 秒，自带防抖去重与右上角浮动锚定；
- **sing-box Both 模式修复**：`mode.has_tun()` 让 Both 模式同时正确生成 tun 与 mixed inbound。

### 🔄 内核管理与状态链路
- **内核运行中热更新**：解除内核卡片上「立即更新」的历史门禁，全面支持运行中直接热更新内核并自动重启生效；
- **统一 `kernel_serving()` 判据**：修复降级运行时连接审计抽屉、流量统计、规则页被误判为「未启动」导致数据消失的缺陷；
- **双层日志与崩溃快照**：内核异常退出时自动快照日志尾部至 `logs/kernel-crash-*.log`；引入 tracing 双层日志（控制台 + 7 天滚动文件），GUI 增加「打开日志目录」直达入口。

### 🎨 界面与平台细节
- **幽灵标题栏自愈**：修复 Windows 窗口最小化恢复时的幽灵标题栏问题（实测到幻影非客户区才动态剥离 `WS_CAPTION`）；
- **订阅源表单重构**：订阅源添加/编辑表单升级为现代内联报错与全宽布局。

---

# 🚀 VProxy v1.16.17 发布说明 / Release Notes

🎉 **VProxy v1.16.17** 补丁版本：**端口映射失效治理** + **杀软件自动恢复** + **死节点去假绿** + **双层日志**（v1.16.18 在此基础上做了冷启动重试、45s 周期自愈与调度抽屉增强的进一步强化）：

### 🧹 端口映射失效治理
- **映射不再静默回落主节点**：映射目标节点失效时跳过该端口的监听与 `IN-PORT` 规则并告警，杜绝"改绑失败悄悄走主节点"；
- **失效显式标记**：端口映射列表状态列显示「⚠ 失效」并附说明 Tooltip。

### 🩹 启动链路与连通性真实性
- **杀软件自动恢复**：检测"系统代理仍指向本应用端口但端口已死"的异常退出残留，下次启动自动恢复代理连接（检测先于注册表自愈执行，避免自愈清零开关后指纹失效）；
- **死节点去假绿**：204 探活通过后再向内核 API 确认主选路出站真实活性，死节点不再全绿误导；
- **连通性判据统一**：`kernel_serving()` 修复降级运行时连接审计、流量统计、策略组等面板被误判「未启动」的问题。

### 📜 可观测性
- **双层日志**：控制台 + `data/logs` 按天滚动（保留 7 天），GUI 新增「打开日志目录」直达入口；
- **内核尸检日志**：内核异常退出时自动快照日志尾部至 `logs/kernel-crash-*.log`，run 目录清理后死因仍可追查。

---

# 🚀 VProxy v1.16.16 发布说明 / Release Notes

🎉 **VProxy v1.16.16** 正式发布！本版本重点带来**测速引擎与管线的全面重构**（自定义测速目标 URL、NAT 洪峰与死节点双重超时消除、三阶段分流进度、P2P 延迟复测）与**节点卡片交互缺陷修复**：

### ⚡ 测速引擎与管线重构
- **自定义测速目标 URL**：常规设置中开放测速目标 URL 配置项（默认 `http://cp.cloudflare.com/generate_204`），备用目标探测机制完善且全局超时时间真实生效；
- **消除死节点双重超时**：重构探活流程，消除原本在内核代理层与 HTTP 探测层的串行重叠超时；Hysteria2 与 AnyTLS 协议改由 Mihomo 极速并发握手探活；
- **消除端口与 NAT 洪峰**：优化批量测速并发窗口与连接复用机制，防止瞬间海量 socket 耗尽 Windows 动态端口或撑爆路由器 NAT 连接表；
- **测速后代理自检与自愈**：全量测速完成后自动触发当前代理实例健康状态自检，遇异常自动恢复重启，保障代理长效稳定；
- **消减 TCP 预筛瓶颈**：优化预筛选超时上限与并发调度，彻底消除海量超时节点堆叠导致的 400s 慢速卡顿瓶颈；
- **三阶段测速进度分流**：「测速全部」明确区分 **DNS 预解析**、**TCP 预筛** 与 **真实代理验证** 三阶段，实时动态反馈精准进度与状态；
- **P2P 冷路径延迟二次复测**：针对冷启动握手较慢的 P2P 型网络（如 URnetwork 等节点），当首测延迟 > 500ms 时自动触发二次复测并取最小值，快节点免等双倍时间，结果更真实可靠；
- **统一延迟与口径对齐**：启用 unified-delay 统一延迟计算机制，修复探测回退时的计时偏差。

### 🖱️ GUI 交互与细节修复
- **节点卡片交互冲突修复**：修复在同名或相似指纹节点场景下 egui ID 碰撞导致的文本捕获与点击穿透冲突，全面恢复卡片双击切换、点击聚焦与悬停动效。

---

# 🚀 VProxy v1.16.15 发布说明 / Release Notes

🎉 **VProxy v1.16.15** 正式发布！本版本全新上线**扩展插件商店**，将**近 30 天流量统计升级为交互式堆叠柱状图**，并带来 **TUN / MTU 10040 警告根治**与 **Socks5/OpenVPN 内核选路修复**：

### 🧩 扩展插件商店全新上线
- **插件商店菜单**：在「扩展功能」抽屉中新增独立的「插件商店」入口，支持一键安装、卸载与快速拉取，配置持久化落盘；
- **自适应紧凑卡片**：插件卡片采用 1~3 列响应式多列网格，内边距与排版精简轻量，清晰展示插件状态、版本、作者及主页；
- **内置官方插件**：首批内置 **GitHub Gist 发现插件**，支持按协议过滤与深度翻页，一键全网扫描公开分享的节点与订阅。

### 📊 近 30 天流量统计升级为每日柱状图
- **自然日连续序列**：告别原先 4 列纯文本表格，重构为过去 30 天自然日每日堆叠柱状图，连续无缝展现历史用量；
- **上下行堆叠展示**：柱状图下层为下行流量（主题强调色），上层堆叠上行流量（成功绿），无流量天显示轻量基准线；
- **自适应网格与悬停 Tooltip**：Y 轴依据最大单日峰值自适应并绘制参考标尺线；鼠标悬停任意柱子即时弹出浮动 Tooltip，精确展示当日下行、上行与总计流量。

### 🛡️ 内核与网络传输修复
- **根治 TUN 下 UDP/QUIC 报文 10040 警告**（#13）：解决 Windows 平台 `WSAEMSGSIZE (10040)` 错误，针对 IPv6 与 TUN 适配器下的报文分段与发送缓冲区限制进行自适应保护；
- **Socks5 握手保护**：Socks5 节点未显式声明 udp 时不再强制注入 `udp: true`，防止对纯 TCP socks5 节点造成握手异常；
- **OpenVPN 选路分流**：完善 OpenVPN CBC/SHA1 遗留加密套件与 AEAD 套件在内核选路中的平滑分流机制。

---

# 🚀 VProxy v1.16.14 发布说明 / Release Notes

🎉 **VProxy v1.16.14** 补丁版本：修复 **macOS 构建缺失**（v1.16.13 未产出 mac 包的原因）与**内核更新器三处缺陷**，请 v1.16.13 用户直接升级本版。

### 🍎 macOS 构建修复
- v1.16.13 的 mac 包缺失真因：`ProxyChild::Standard` 改持 `Box<Child>`（large_enum_variant 优化）时，`src/proxy/tests.rs` 里一个 **`#[cfg(target_os = "macos")]` 测试辅助函数的构造点漏包 `Box`**——该代码 mac 才编译，Windows 门禁/全量测试从未覆盖，mac CI 一编译即 E0308（连续 4 次失败）；
- 修复后 macOS CI 连续两轮全绿；教训固化进 AGENTS.md：cfg 平台专属代码不受本地门禁覆盖，等价改写后必须全库 grep 同类构造点复核。

### 🔄 内核更新器三修（配合 VP-Core 1.7.8）
- **兜底常量停更半年**：`VPCORE_TAG` v1.6.2 → v1.7.8（GitHub API 限流走兜底时会装回远 ancient 版本），三平台资产的 sha256 与字节数按官方 SHA256SUMS 实测校准；
- **失败不再谎报"已是最新"**：在线检查失败（API 限流/网络受限）时如实提示"依据离线信息可能过期，请稍后重试"，不再让用户以为更新坏了；
- 事故复盘：v1.7.8 发布当日，用户更新走过期缓存装回了官方 v1.7.7——升级本版后更新链路指向正确的 v1.7.8 资产。

---

# 🚀 VProxy v1.16.13 发布说明 / Release Notes

🎉 **VProxy v1.16.13** 正式发布！本版本重点打磨**订阅源页与流量统计页的交互细节**（操作列、状态列、命中修复），配合 **VP-Core 1.7.8 内核三修复**（per-连接流量计数 / UDP 记账 / 中断丢账），并落地**提交门禁**与 **release 体积优化**：

### 🧩 订阅源页交互升级
- **新增「操作」列**：流量配额列右侧每行「更多」下拉，与**右键菜单共用同一套条目**（拉取 / 代理拉取 / 编辑 / 禁用启用 / 推送 / 测速 / 节点列表 / 复制订阅链接 / 删除），抽成 `source_row_menu` 单一实现永不同步漂移；
- **状态列瘦身**：移除「⚠️ 同质 xx%」「独有 N」行内徽标（同质化分析完整保留在「反向剔除同质化源」弹窗），仅保留「⚠️ 空源」失效预警；
- **点击行为修正**：流量配额格点击不再弹编辑框；操作列「更多」下拉点击命中修复（整行交互区让位，egui 后注册者在上）；标题去 `⌄` 缺字形方框。

### 📊 流量统计页清爽化
- 节点 / 域名 / 软件三个流量排行移除行内「运行中」「SS/VMESS」状态胶囊（与订阅源页同质重复）；
- 数据源由 VP-Core 1.7.8 内核修复兜底：per-连接计数实时可见 + UDP（QUIC/HTTP3）流量首次进统计 + 中断连接不丢账。

### 🛡️ 内核更新体验
- **内核运行中允许更新**：更新内核不再要求先停代理——下载落盘后**自动重启代理**生效（Windows 运行中 exe 可改名特性 + 提权交接同一套 3 秒轮询）。

### 🔍 解析修正
- `insecure` 开关全协议如实解析（ss/vmess/vless/trojan/hysteria2/tuic 等别名写法归一）；
- vless / trojan 导出补标准 `tls` 段与 `ws-opts`（此前导出的链接在第三方客户端缺 TLS 配置）。

### ⚙️ 工程化
- **提交门禁**：`AGENTS.md`（实测纪律历史教训）+ pre-commit 钩子（fmt / clippy -D warnings / 无头编译门 / 全量测试，本地完整复现 CI）；
- **237 条 clippy 债务清零**（`-D warnings` 从此常绿）+ 全仓 fmt 漂移修复；
- **release 构建优化**：`lto = "fat"` + `codegen-units = 1`（对齐 VP-Core 内核配置），安装体积 **48.5 → 41.0 MB（−15.5%）**。

---

# 🚀 VProxy v1.16.12 发布说明 / Release Notes

🎉 **VProxy v1.16.12** 正式发布！本版本配合 **VP-Core 1.7.7 原生 OpenVPN 客户端**，实现 **OpenVPN 家宽 / VPN Gate 类节点的双内核支持**，并配套面板格式回归测试与全套文档矩阵更新：

### 🌐 内核选路：OpenVPN 升级 VP-Core 优先
- **VP-Core 原生出站优先**：`openvpn` 协议选路从「仅新版 mihomo」升级为 **VP-Core 优先（mihomo 兜底）**——VP-Core 1.7.7 纯 Rust 客户端实测 VPN Gate 家宽节点全链路 204；内核协议白名单同步放行；
- **vp_core 编译器白名单放行**：`type: openvpn` 节点不再被剔除，配置完整直通进 VP-DSL（含 `ca`/`cert`/`key` PEM），DSL 生成 `node "..." openvpn { ... }` 块；
- **面板字段透传**：`dev` / `auth` / `handshake-timeout` 等面板扩展字段原样保留，不破坏解析与编译。

### 🧪 回归测试
- **面板 anchor 格式专项**：`ca: &hwca |` 锚点 + `*hwca` 别名引用（本订阅 78/79 节点复用首节点 PEM 的形态）断言 serde_yaml 展开后每节点拿到完整 CA/证书；
- **vp_core 编译端到端**：openvpn 节点经编译器进 IR JSON 与 VP-DSL 双产物断言（server/port/cipher/CA 逐字段）；
- **VP-Core 侧哑证书回归**：X.509 v1 哑客户端证书判定单测（`VPNGateClientCert1` 真实样本）。

### 📚 文档矩阵更新
- `docs/architecture.md` 协议 × 内核矩阵：VP-Core 行补 `openvpn`，选路序列补 `openvpn → VP-Core（mihomo 兜底）`；
- 中英文 README：VP-Core 矩阵行补 `openvpn`，选路要点更新。

### ⚠️ 说明
- OpenVPN 数据信道支持 AEAD（GCM/ChaCha20）与 CBC+HMAC-SHA1（SoftEther/VPN Gate 兼容）；不支持 tls-auth/tls-crypt 与 UDP 传输；VPN Gate 免费节点存在常态漂移（掉线 / 服务端禁认证），节点测速与连接报错如实反映。

---

# 🚀 VProxy v1.16.11 发布说明 / Release Notes

🎉 **VProxy v1.16.11** 正式发布！本版本重点扩展 **7 个新协议的解析与导出**、落地 **流量统计持久化（保留 30 天）**，并实现 **XHTTP 传输层内核选路自动升级**，同步整理了全套架构文档：

### 🌐 协议矩阵扩展：7 个新协议解析 + 导出
- **新增 URI 解析器**：`snell` / `naive(+https/+quic)` / `mieru` / `ssh` / `tailscale` / `juicity` / `shadowtls`（`shadowtls://` 支持 `next=` 内层 SS 链接，合并为 mihomo `plugin: shadow-tls` 形态）；
- **分享链接导出**：上述协议全部支持一键重建分享链接（ShadowTLS 导出为合并后的 ss 节点链接，可直接回环再解析）；
- **ShadowTLS 双内核导出**：mihomo 走 `plugin: shadow-tls` 合并节点直通；sing-box 1.11+ 走 `shadowtls` endpoint + `detour` 挂载形态。

### 🚦 内核选路升级
- **juicity 专属 VP-Core**：mihomo 无此协议、sing-box 自 1.12 起移除，自动选路直指 VP-Core（客户端对齐官方 Go 实现线格式）；
- **XHTTP/SplitHTTP 传输层自动升级**：选路不再只看协议——`vless/vmess/trojan + network: xhttp` 命中时自动改由 VP-Core 运行（mihomo 无此传输层实现），回退与通知机制完整保留；
- **白名单放行**：`snell`（Shoes 优先）、`mieru`、`ssh`（sing-box 优先）、`naive`（VP-Core 优先）。

### 🛠️ VP-Core 编译器与 DSL
- **juicity 主节点完整编译支持**：类型白名单放行、UDP 标记补齐、`insecure` / `congestion-*` / `pinned-cert-chain` 重名 alias 归一，防止 VP-Core 解析 duplicate-field 报错；
- **修复 alias 归一短路缺陷**：`or_else` 链在首个 alias 命中后跳过剩余键清理的问题。

### 📊 流量统计持久化（保留 30 天）
- 内核每秒采样的流量增量按**小时桶**落库（60s 批量刷 + 跨小时/退出收尾，重启最多丢最后一分钟增量）；
- 流量页新增 **「📈 近30天」** tab：按天聚合上行/下行/合计，打开或 5 分钟过期时懒加载；
- 超过 30 天的小时桶随启动裁剪自动清理，主库不膨胀。

### 📚 文档整理
- 新增 `docs/architecture.md` 作为现状唯一事实源（模块地图、协议 × 内核矩阵、内核偏好与回退规则）；
- 中英文 README 协议章节重写为 6 内核连接矩阵，新增文档索引；历史设计文档（design / requirements / tasks）标注存档定位；
- 全仓 `cargo fmt` 格式规范（含 route_trace 尾随空格修复），通过格式门禁。


# 🚀 VProxy v1.16.10 发布说明 / Release Notes

🎉 **VProxy v1.16.10** 正式发布！本版本重点全面支持了 **VP-Core 1.7.3 原生 MASQUE 代理协议（Cloudflare WARP 极速出站）**，根治了**策略组抽屉展开时节点详情弹窗被图层遮挡**的问题，并优化了顶层模态交互规范与 VP-DSL 配置生成：

### 🌐 内核引擎：VP-Core 原生支持 MASQUE 协议
- **全面解禁 MASQUE 出站调度**：
  - 对接 VP-Core 1.7.3 原生 MASQUE 协议栈（CONNECT-UDP / CONNECT-IP over HTTP/3），解禁内核协议白名单与兼容性拦截，选择 VP-Core 时无需再被动降级回退；
  - 修复此前 VP-Core 编译生成配置时将 MASQUE 节点剔除并回退至 DIRECT 直连的问题；访问 `linux.do` 等高严苛 Cloudflare WAF 站点时直接走通 WARP 官方骨干网隧道，享受零丢包与免盾秒开体验。
- **配置与 DSL 生成对齐**：
  - 自动为 `type: masque` 节点补齐 `udp: true` 特性标记，保障 WARP 隧道及 QUIC 流量的 UDP 转发能力；
  - 补全 `compile_vp_dsl` 声明式语法对 `dns: ["1.1.1.1", ...]` 等数组配置项的格式化生成支持。

### 🎨 界面交互：策略组抽屉与节点详情模态层级修复
- **图层层级（Layer Order）提权**：
  - 将「节点详情」弹窗提升至 `egui::Order::Tooltip` 最高优先级图层，彻底解决右侧策略组抽屉（`Order::Foreground`）展开时节点详情被完全覆盖挡住的问题。
- **全屏模态遮罩与快捷关闭**：
  - 新增 `Order::Tooltip` 半透明全屏背景遮罩，聚焦弹窗视觉并阻断对下层抽屉与卡片的穿透点击；
  - 支持点击遮罩空白区域或按下键盘 `Escape` 键快速关闭弹窗，默认屏幕绝对居中对齐（`Align2::CENTER_CENTER`）与视口边界自适应。
- **复制反馈增强**：
  - 优化复制全部节点配置到剪贴板时的状态栏即时反馈文案。

---

# 🚀 VProxy v1.16.9 发布说明 / Release Notes

🎉 **VProxy v1.16.9** 正式发布！本版本重点根治了 **Windows 10/11 环境下程序最小化或停放至托盘后出现的“未响应” (Not Responding) / 界面冻结卡顿** 问题，全面升级了 `eframe` 事件循环架构，并深度优化了剪贴板大文件识别与窗口还原机制：

### 🛠️ 稳定性与架构：彻底根治 Windows 最小化“未响应”
- **双阶驱动事件调度重构 (`App::logic` 与 `App::ui`)**：
  - 在 `eframe` 底层机制中，窗口处于最小化或停放遮挡状态时，渲染器判定 `show_ui == false` 并完全跳过 `ui()` 阶段；
  - 本版本将托盘事件消费、后台管道消息轮询 (`poll_bg`)、窗口还原状态机以及周期性心跳守护彻底前置移入 `App::logic` 驱动；
  - 确保窗口在最小化期间，托盘交互与后台消息以毫秒级持续流转，彻底根除因消息循环停摆超 5 秒触发的 Windows DWM 幽灵窗口（标题栏 `(未响应)`）假死。
- **Win32 消息泵极速唤醒 (`WM_NULL`)**：
  - 托盘工作线程在派发事件与触发 `trigger_waker` 时，主动向主窗口句柄 `HWND` 发送 `WM_NULL` 空消息；
  - 瞬间打破阻塞在 `GetMessageW` / `MsgWaitForMultipleObjectsEx` 中的 Win32 消息循环，托盘点击唤醒延迟由原先的 10~24 秒骤降至 **< 5ms 秒开**。
- **完善任务栏常规最小化窗口唤回**：
  - 补全 `unpark_from_tray` 的原生还原分支，当窗口由 Windows 任务栏正常最小化（而非收起停放）时，显式调用原生 `ShowWindow(hwnd, SW_RESTORE)` 与 `SetForegroundWindow`，确保任何场景下托盘点击均可瞬间拉回主窗口并置顶激活。

### ⚡ 剪贴板识别异步化：告别大配置阻塞
- **离线反序列化解耦 (`tokio::task::spawn_blocking`)**：
  - 将 Ctrl+V 粘贴时的 `paste::intake`（含数千节点与分流规则提取）移入后台线程池异步运算，运算完成后通过 `BgMsg::PasteIntakeDone` 回传结果；
  - 彻底规避 22KB ~ 5MB+ 庞大 Clash YAML 配置反序列化对 UI 渲染主线程的同步阻塞，Ctrl+V 粘贴零掉帧。
- **启动与关闭安全拦截加固**：
  - 优化启动前 5 帧内的系统关闭消息防御，并为退出态加入前置快速返回，保障生命周期平稳收尾。

---

# 🚀 VProxy v1.16.8 发布说明 / Release Notes

🎉 **VProxy v1.16.8** 正式发布！本版本重点修复了**大文件订阅（如 5MB 庞大节点配置）拉取被 6 秒响应头超时误杀**的问题，彻底重构了**服务状态项点击系统浏览器的直连极速秒开链路**，并修复了外部双引号导致的 `%22` 误解析缺陷：

### 📦 订阅采集：大文件与慢服务端自适应超时
- **单候选源响应头预算自适应放宽**：
  - 针对绝大多数机场/自建的常规单候选订阅源，彻底解除针对 GitHub 镜像竞速设计的 6 秒硬编码限制；
  - 响应头预算自适应放宽为 `budget.saturating_sub(3s).max(15s).min(budget)`，在默认 30s 预算下给予服务端足足 **27 秒** 的首包等待时间（若设置更大超时，响应头时间按需动态跟随扩大）；
  - 彻底根治 5MB 等复杂配置在服务端计算、压缩、下发首包响应头时被 `6s 内未收到响应` 提前掐断的问题。
- **数据块传输抗抖动能力提升**：
  - 将响应体数据流式读取的空闲超时 `BODY_IDLE_TIMEOUT` 由 **5 秒放宽至 15 秒**；
  - 为大文件在跨国公网链路下的 TCP 抖动重传与拥塞提供更稳健的容错保底。

### ⚡ 交互响应：默认浏览器直连秒开与 URL 脱敏
- **注册表解析直连秒开（< 10ms）**：
  - Windows 端优先直接从注册表 `UrlAssociations\https\UserChoice` 读取用户默认浏览器可执行命令，通过 `CreateProcessW` 极速拉起进程；
  - 彻底规避传统 `ShellExecuteW` 向全系统所有顶级窗口广播 DDE (`WM_DDE_INITIATE`) 造成的 300ms ~ 2000ms 假死迟钝感。
- **精准去除多余引号与 `%22` 误解析**：
  - 命令行占位符替换前自动执行 URL 去引号净化，绝不向浏览器外部硬塞多余双引号；
  - 彻底解决 Chromium / Edge 浏览器将末尾双引号编码为 `%22` 并导致目标网址无法访问的问题。
- **COM STA 降级兜底与即时视觉反馈**：
  - 降级走 ShellExecuteW 时在专属后台线程声明 `COINIT_DISABLE_OLE1DDE`，杜绝阻塞 UI 线程；
  - 服务状态项点击引入鼠标按下即时微态高亮与 1.5 秒激活反馈，支持右键单独单项测速。

---

# 🚀 VProxy v1.16.7 发布说明 / Release Notes

🎉 **VProxy v1.16.7** 正式发布！本版本重点重构了**控制台仪表盘的自适应排版体系**，彻底解决了完整版与简易版下的卡片裁切、间距与重叠问题，并全面修复了**单节点测速点击暂停/停止后无法即时熔断**的缺陷：

### 🎨 仪表盘：完整版与简易版像素级精细自适应重构
- **根治出站模式胶囊与链式代理截断**：
  - 提升完整版第 3 行基准行高至 `148.0px`（总高 `168.0px`），为出站模式分配 `62.0px`、链式代理分配 `101.0px`；
  - 出站模式三段式胶囊切换器（规则 / 全局 / 直连）圆角完整圆润呈现，四边留白匀称，彻底消除文字截断；
  - 链式代理“后置”节点选择行与卡片底边拥有充裕安全边距，垃圾桶清理图标与按钮边框完整呈现，绝不贴底。
- **差异化自然间隙与绝对几何定位**：
  - 完整版两卡之间拥有精确的 **`5.0px` 上间距**，子模块紧凑统一；
  - 简易版出站模式高度调整为 **`82.0px`**，两卡间距优化为舒展自然的 **`8.0px`**，告别割裂空旷感；
  - 采用绝对几何定位渲染两张子卡片，彻底免疫 `scope_builder` 自动收缩光标导致的子卡片叠盖缺陷。
- **标题对齐与节点区垂直居中**：
  - 出站模式与链式代理标题均直接对齐卡片顶端，与左侧服务状态、分流规则及右侧策略组标题**严格处于同一水平基准线**；
  - 链式代理下方节点选择区（前置与后置）根据卡片可用空间自适应垂直居中，上下留白高度对等。
- **底栏防重叠与文字清晰度治理**：
  - 收敛底栏各卡片高度与边距，在 1.2x 等高 DPI 缩放下依然与底部状态栏保留充足安全呼吸间隔；
  - 强化 CentralPanel 及所有卡片的嵌套裁切保护 (`ui.clip_rect().intersect(...)`)，彻底杜绝内容越界绘制；
  - 移除底栏标题双次偏移绘制的伪加粗逻辑，彻底消除字符重影与模糊。

### ⏹ 测速体验：全链路即时熔断与停止
- **单节点流式测速取消令牌全接入**：
  - 在 `speedtest_one_download` 的 Ping 探测、Download（拉流工作协程与 48 轮高频采样）及 Upload（上传工作协程与 40 轮采样）以及落库前全链路增加 `cancel_token` 探测；
  - 用户点击“⏹ 停止测速”时，底层网络拉流瞬间 `break` 退出，不再消耗多余网络流量与带宽；
  - 在消息中枢 `poll.rs` 中自动拦截丢弃已取消采样的通道残留帧，同步复位 UI 忙碌状态，彻底杜绝点击停止后界面仍跑完全程的缺陷。

---

# 🚀 VProxy v1.16.6 发布说明 / Release Notes

🎉 **VProxy v1.16.6** 正式发布！本版本重点上线了 **节点右键路由追踪全景诊断（5 大环节实时白盒诊断）**，深度对接了 **VP-Core v1.7.0 原厂 Explain 推演引擎** 与 **原生 `.vp` 声明式 DSL 编译生成**，并全面加固了 **策略组熔断保底 (`fallback: "DIRECT"`)** 与 **多数据源 IP 风控自愈链路**：

### 🧭 路由追踪：节点 5 大环节白盒链路推演与诊断
- **全景分流流水线拆解**：
  - 节点右键菜单新增「🧭 路由追踪」，清晰拆解流量流经内核的完整生命周期：`01 入站会话`（真实 TCP 握手 RTT）、`02 协议嗅探`（TLS SNI 提取 / 内核 DNS 真实反查）、`03 规则逐级匹配`（逐项匹配过程与短路截断）、`04 路由动作`（策略组自动优选与裁决决策）与 `05 终结点决策`（远端真实端到端网络实测）；
- **界面极致精炼与防抖动**：
  - 移除多余的通告横幅，将网络采样状态平滑收拢至右上角动态指示胶囊内，彻底消除诊断弹窗高度频繁上下跳动；
- **全场景双模平滑自适应**：
  - 运行 `VP-Core` 时直连原厂 `/routes/explain` API，点亮内核原生白盒推演徽章与微秒级 CPU 时序；
  - 运行 `Mihomo` / `sing-box` / `Xray` 或离线时，毫秒级自动降级至客户端同构白盒推导引擎，全场景 100% 稳定可用，对其他内核零侵入、零破坏。

### 🛡️ 策略组防断网：VP-Core `fallback: "DIRECT"` 熔断保底
- **策略组全员失效自动兜底**：
  - 为 `VpCoreCompiler` 编译输出的所有策略组自动注入 `fallback: "DIRECT"` 熔断保护；
  - 当策略组中所有节点同时断联超时或正则筛选为空时，内核自动将流量平滑回退至直连出站，彻底根除整机全局断网。

### ⚡ 声明式 DSL：VP-Core 原生 `.vp` 极简配置与 CEL 规则对接
- **原生块结构与 Google CEL 表达式引擎**：
  - 支持 `inbound`、`dns`、`node`、`group`、`route` 原生极简块语法编译，彻底摆脱 YAML 缩进错误与 JSON 语法冗余；支持 CEL 复合条件表达式（AND / OR / NOT 零开销比对）；
- **全套可视化查看与导出支持**：
  - 「分流策略组」->「配置」新增 **`VP-Core 原生 DSL (.vp 声明式)`** 选项卡，提供即时语法高亮预览与一键复制；
  - 节点池「📥 导入/导出」菜单新增 **`导出 VP-Core 原生 (.vp DSL)`**；
  - 本地 HTTP API 开放 `/api/export/vp` 导出接口。

### 🌐 网络画像：IP 落地风控多源降级与代理穿透
- **四级数据源灾备**：
  - 新增 `api.ip.sb` 作为第三级落地风控数据源，形成 `ipinfo.io -> ipwho.is -> ip.sb -> ip-api.com` 完备降级链，彻底根治单点速率限制与网络超时；
- **智能直连与代理双通道穿透**：
  - 引入 `direct_client` 防外部环境变量污染，并在直连受阻时自动无缝降级走本地代理通道查询，确保节点机房/住宅与 ASN 识别永远成功。

---

# 🚀 VProxy v1.16.5 发布说明 / Release Notes

🎉 **VProxy v1.16.5** 正式发布！本版本重点提升了**故障可诊断性（完整错误链透传）**、修复了**应用内更新的重启竞态**，并适配升级内置 **Shoes v0.3.5** 内核 (PR #11)：

### 🔍 诊断体验：GUI 错误提示完整错误链透传
- **anyhow 错误链全量透出**：
  - 代理启停、配置读写保存、节点切换等失败时，状态栏不再只显示顶层 context（例如干巴巴的“Mihomo Rhai 覆写失败”），而是透传完整错误链直至内核原始报错，一处报错即可定位根因；
  - 启动/停止/热切换失败详情同步落档 `startup.log`，崩溃与失败留档可回溯。

### 📝 配置覆写：Rhai 脚本缺 return 精确提示
- **unit 返回前置拦截**：
  - Rhai 覆写脚本忘写 `return config;` 时，不再报晦涩的执行错误，而是前置拦截并精确提示“fn main(config) 必须以 \`return config;\` 结尾（或改用直接操作 config 变量的扁平语句写法）”；
  - Mihomo/YAML 覆写失败的错误提示附带修复入口指引（「代理 → 策略组 → 配置」修复或清空脚本）。

### 🔄 应用内更新：安装前体面停止内核
- **修复更新重启竞态**：
  - 触发应用内更新时，先体面停止代理内核再交棒安装器；此前安装器强杀进程会使内核被 Job Object 连坐终止、状态残留，导致更新重启后代理连续秒败；
  - 更新前的停止失败不再阻断更新流程，失败详情落档 `startup.log`。

### 👟 Shoes 内核升级至 v0.3.5 (PR #11)
- **client 策略组字段破坏性变更适配**：
  - Shoes v0.3.5 将 client 策略组的 `strategy` 字段更名为 `type` 且无兼容别名，编译器已同步适配，并用真实内核双向 dry-run 实证通过；
  - 内置锁定版本 `SHOES_TAG` 升级至 `v0.3.5`，三平台离线兜底摘要与体积同步更新。

---

# 🚀 VProxy v1.16.4 发布说明 / Release Notes

🎉 **VProxy v1.16.4** 正式发布！本版本重点加固了 **macOS TUN 会话恢复与系统代理回滚机制 (PR #10)**，引入了**单调操作序号与请求所有权机制（Request Ownership）**，全面升级了 **Mihomo 真实公私网 IP 嗅探保护** 与 **配置热重载事务安全**：

### 🍎 macOS：TUN 真实端口探测、Native DNS 防泄露与会话恢复 (PR #10)
- **真实 TCP Listener 状态探测**：
  - 针对 macOS 普通用户非提权预检端口时因前序 root 内核残留套接字导致 `bind` 报错的痛点，重构为主动探测真实的 TCP listener 状态，杜绝虚假端口占用报错与重启失败；
- **Native DNS 自动注册与防泄露**：
  - 最终 TUN 与 DNS 均开启时默认配置 `tun.dns-mode: native`，注册系统级临时解析器，防止接口范围的局域网 DNS 绕过 TUN，彻底解决“显式代理正常但 TUN 无法上网”问题；
- **Privileged Helper IPC v2 会话保护**：
  - 引入基于 `SessionId`、单调请求序号与进程启动时刻（`process_instance`）校验的会话认证机制，防御 PID 复用与重放攻击，启动失败退出未确认时保留会话与快照供安全重试；
- **系统代理回滚事务加固**：
  - 精准捕获并保存 HTTP/HTTPS 双协议及原网络服务名；命令失败明确报错，只清理指向自身端口的协议项，不覆盖首次原快照。

### ⚡ 代理调度：单调操作序号与请求所有权机制 (Request Ownership)
- **旧异步任务自动作废与取消**：
  - 为 Start、Stop、热重载与节点切换引入全局单调自增 `reserve_request()` 序号；连续操作时自动作废排队中的旧任务，杜绝晚到异步回调导致界面错乱或错误重新拉起旧内核的并发竞态 Bug；
- **专属启动失败通知生命周期**：
  - 引入 `FailedProxyStartNotice`，仅在新内核真正就绪时清除对应操作的报错提示，避免错误提示被意外冲掉或残留。

### 🎯 路由嗅探：Mihomo Fake-IP 嗅探恢复与真实 IP 保护
- **精准补集过滤（fake_ip_recovery_skip_destinations）**：
  - 仅对 198.18.0.0/15 与配置的 Fake-IP 段执行 SNI 嗅探恢复，真实 IPv4、IPv6 与本地局域网全部排除保护，彻底杜绝真实 CDN 节点 IP 在命中 DIRECT 时被强行篡改为域名并二次解析引发的媒体断流与重连死循环。

### 🛡️ 配置覆写：事务安全与沙箱校验
- **配置持久化与热重载串行事务锁定**：
  - 活动配置与待应用配置独立回滚，数据库写入与热重载实行串行事务锁定，UI 明确区分“已生效”与“重新连接后生效”；
  - YAML 解析与 Rhai 脚本执行返回明确失败，Rhai 语法错误前置拦截禁止保存，保存期间锁定编辑器防止用户草稿丢失。

### 🚀 CI/CD 与多平台构建稳定性
- **全平台发布容灾与重试机制**：
  - GitHub Actions 跨平台 Release 资产轮询时间延长至 20 分钟，Windows 发布增加 5 次间隔重试机制，免疫 GitHub API 瞬时 500 波动；
  - 优化订阅并发单测的时钟断言，完善无头模式（`--no-default-features`）编译，消除构建警告。

---

# 🚀 VProxy v1.16.3 发布说明 / Release Notes

🎉 **VProxy v1.16.3** 正式发布！本版本重点解决了**内核管理更新检查与版本倒退误判问题**，全面升级了 **VP-Core 编译适配层**，并正式锁定内置最新的 **VP-Core v1.6.2** 极速稳定版内核：

### 🛠️ 内核管理：检查更新直连隔离、Semver 严格比对与离线缓存透出
- **直连通道彻底隔离外部环境变量**：
  - 显式为直连探测客户端配置 `.no_proxy()`，避免受系统代理或历史失效环境变量污染；连接超时提升至 6 秒，保障弱网或直连丢包下的版本探测成功率；
- **Semver 严格大小偏序比对**：
  - 引入规范的语义化版本（Semver）三段数字清洗与严格偏序比对，彻底根除当在线探测因网络中断降级读取旧缓存时反向将旧版本误当作“可更新”推荐的逻辑漏洞；
- **离线缓存透明化感知**：
  - 在“内核管理”抽屉与版本卡片中，对来源自本地快照的版本显式标注“（缓存）”或“（可更新·缓存）”，并在悬浮 Tooltip 中清晰解释离线状态，杜绝界面信息歧义。

### ⚡ 代理编译器：VP-Core 编译适配升级与抗阻断加固
- **阻断性 ECH 配置彻底清洗**：
  - 针对大陆防火墙（GFW）对含 ECH（Encrypted Client Hello）扩展实施全网静默丢包的现状，在生成 VP-Core 运行时配置时自动剥离 `ech` 与 `ech-opts`，使原本卡死超时的海外优选节点恢复标准 TLS 1.3 极速握手，耗时从 10 秒超时骤降至 200ms 秒连；
- **WebSocket 标准 User-Agent 标头自动补齐**：
  - 为所有 WebSocket 传输节点自动补齐标准 Chrome 浏览器标头，杜绝经 Cloudflare CDN 边缘节点时因缺少浏览器特征触发的 400 Bad Request 阻断。

### 📦 内核资产升级：全面锁定最新稳定版 VP-Core v1.6.2
- **官方内置锁定版本升级至 `v1.6.2`**：
  - 包含底层 `WsStream::poll_write` 异步分帧重发数据损坏根治、ECH 握手 2.5s 快速超时自愈、REJECT 规则静默 403 响应（彻底消除 502 Bad Gateway 报警）以及 DNS 直连解析查空平滑降级系统原生解析等全部高并发稳定性成果。

---

# 🚀 VProxy v1.16.2 发布说明 / Release Notes

🎉 **VProxy v1.16.2** 正式发布！本版本全面整合了面向 macOS 平台的常驻后台与 TUN 守护能力、大幅提升了海量脏数据订阅源的容错解析效率，并完成了全工程历史兼容项清理与交互保障：

### 🍎 macOS：Dock 最小化常驻、登录恢复与 TUN 守护加固 (PR #9)
- **Dock 优雅常驻与生命周期管理**：
  - 针对 macOS 缺乏通用系统托盘的平台特性，点击窗口关闭按钮时通过 `ViewportCommand::Minimized(true)` 拦截退出并最小化收进 Dock，维持代理与 TUN 路由不中断；显式退出时置位 `force_quit`，确保释放所有资源并平稳退出守护进程；
- **LaunchAgent 用户级登录自动启动与节点状态持久恢复**：
  - 支持在用户登录系统后自动启动并恢复记忆的代理节点状态，无需手动打开界面重连；
- **独立内核看护任务与崩溃退避重试**：
  - 解决 macOS AppKit 在窗口最小化后停止重绘导致渲染主循环挂起的问题，派生独立的 Tokio 守护循环持续维护内核状态，确保崩溃重试机制（2s / 5s / 15s 退避）在后台常驻时始终可靠生效；
- **Darwin 域套接字 `O_NONBLOCK` 继承机理修复**：
  - 在 Privileged Helper IPC 通信中显式配置阻塞模式与读写超时，彻底根治 macOS 内核 `accept()` 继承父级套接字非阻塞标志引起的 `EAGAIN` / `EWOULDBLOCK` 瞬时报错。

### ⚡ 核心解析引擎：超大脏数据公开订阅源容错解码
- **Base64 容错解码与 Unicode C1 控制符兼容**：
  - 彻底修复 `decode_maybe_base64` 在解析数兆字节超大订阅（如 14,000+ 节点的自动化抓取代理池）时，因备注或 query 参数混入个别 Latin-1 / C1 控制字符（`\u{80}`、`\u{93}`）导致整包数据被 `all(!is_control)` 判定为二进制而误丢弃为 0 节点的严重缺陷；
  - 引入代理协议特征快速放行与最高 2% 的控制字符容错机制，实测公开大订阅源解析成功率提升至 100%。

### 🎯 界面交互：Tab 切换机制确认与防误触保障
- **全量 Tab 严格点击触发机制**：
  - 确认并固化侧边栏一级导航、设置页子面板、扩展功能、活动连接、分流规则等全部 Tab 组件的交互响应，确保界面切换严格由明确的鼠标点击（`resp.clicked()`）触发，鼠标移入（hover）仅改变视觉焦点样式，杜绝任何误切页。

### 🧹 工程治理与老版本平滑兼容
- **历史遗留硬编码收敛**：
  - 梳理并收敛工程内部遗存的 `vpn-parser` 命名，优先读取 `VPROXY_*` 环境变量（同时无缝向下兼容 `VPN_PARSER_*`）；
  - 全平台打包配置、Inno Setup、deb、rpm、Scoop Manifest 同步升级至 `v1.16.2`。

---

# 🚀 VProxy v1.16.1 发布说明 / Release Notes

🎉 **VProxy v1.16.1** 正式发布！本版本重点解决了 Windows 旧版本客户端在线平滑升级的向导启动体验问题，并正式引入了面向 macOS 平台的 Mihomo TUN 持久化特权助手服务，实现全平台体验与稳定性的关键跨越：

### 🛠️ Windows：彻底修复在线平滑升级与安装向导体验
- **修复升级向导被误杀导致无弹窗问题**：
  - 优化安装包脚本进程管理，移除原 `taskkill /F /IM vpn-parser.exe /T` 中的 `/T`（子树递归结束）参数；
  - 彻底杜绝老版本客户端（v1.15.x）在「关于」页面点击「更新/安装」后，启动的安装向导因作为子进程被递归自杀的问题，确保点击后安装向导 100% 顺畅弹出；
- **消除安装完成时的 `CallSpawnServer` 报错**：
  - 安装向导启动指令增加 `runascurrentuser` 标志，直接以当前会话凭据启动全新的 `vproxy.exe`，不再依赖失效的进程间提权通知句柄；
- **安装向导强制激活前台**：
  - 在向导初始化时调用 `WizardForm.BringToFront()`，确保老程序退出后向导窗口自动置于屏幕最前台，避免被其他全屏窗口遮挡；
- **残留清理机制加固**：
  - 增加原生 `[InstallDelete]` 声明，平滑清理旧的 `vpn-parser.exe` 与旧桌面/开始菜单快捷方式，历史数据目录与配置 100% 自动继承保留。

### 🍎 macOS：全新集成 Mihomo TUN 模式持久化系统级助手服务 (PR #8)
- **免 Sudo 的生产级特权隔离设计**：
  - 为 macOS 引入独立的 root LaunchDaemon 服务（`com.mateoki.vproxy.tun.<uid>`），用户主界面始终以普通用户权限运行，彻底规避了以往通过 sudo 启动 GUI 导致的 Wayland/Cocoa 崩溃与路径跑偏风险；
  - 首次启用 TUN 时在系统标准授权窗口中完成一键安装，日常启动、停止、切换节点和开关 TUN 复用该服务，无需每次重复输入管理员密码；
- **内核级双向安全鉴权**：
  - GUI 与特权助手通过本地 Unix Domain Socket 通信，基于 macOS 内核级 `getsockopt(LOCAL_PEERPID)`、`getpeereid` 与 `csops(CS_OPS_CDHASH)` 双向严格校验对方的 UID、PID、Hardened Runtime 标志及代码签名 CDHash，杜绝未授权进程仿冒控制；
- **防越权与目录安全校验**：
  - 服务端使用严格的 `openat(O_NOFOLLOW)` 逐级校验机制，拒绝符号链接攻击、特殊设备文件与路径遍历，严格限定在受保护的数据目录中；
- **代码签名与 Hardened Runtime 支持**：
  - CI 全面集成 `codesign --options runtime` 深度签名，提供全新 Universal / Apple Silicon 原生支持；
  - 新增详尽的架构、验证与卸载操作指南文档 [`docs/macos-tun.md`](docs/macos-tun.md)。

### 📦 跨平台生态与双发兼容
- 全平台持续提供双发兼容包支持（`vproxy-*` 主包 + `vpn-parser-*` 镜像包），旧版自动化检测与 Scoop 包管理器平滑无痕过渡。

---

# 🚀 VProxy v1.16.0 发布说明 / Release Notes

🎉 欢迎使用 **VProxy v1.16.0**！本版本是项目发展史上的一次重大里程碑升级：正式确立 **VP 家族品牌核心 —— VProxy**，完成**核心业务逻辑与 GUI 视图彻底解耦**（零逆向依赖无头核心库），引入**跨平台 C-ABI FFI 导出层**与**全新无头 CLI 实用子命令体系**，并对全平台安装包与数据兼容进行无缝迁移：

### 🏷️ 品牌重构：正式升级为 VProxy（VP 家族中枢）
- **告别单一解析器定位，迈向现代化代理工作台**：
  - 项目名称由原本狭义的 `vpn-parser` 全面更名为 **VProxy**，深度契合 VP 生态（`vp-core` 底层内核 + `vproxy` 枢纽工作台）；
  - 命令行名称、二进制可执行文件统一更新为 `vproxy`（Windows 对应 `vproxy.exe`）；
  - 桌面应用标题栏、窗口 ID、关于页与系统托盘同步焕新为 **VProxy**。
- **100% 零心智负担的平滑迁移兼容**：
  - 运行时与数据层内置向下兼容迁移逻辑：若新安装目录下未找到 `vproxy.db`，将自动承接历史 `vpn-parser.db` 与配置目录，老用户直接升级绝不丢失任何订阅源、测速历史或分流规则；
  - 进程互斥与守护清理逻辑同时兼容检测 `vproxy.exe` 与旧版 `vpn-parser.exe`，安装包覆盖升级时自动完成平滑接管。

### 🧩 架构跃迁：核心层与 GUI 彻底解耦 (Headless Core)
- **标准无头共享库架构**：
  - 新增 `src/lib.rs` 顶级入口，将订阅解析、节点模型、6 大代理编译器（Mihomo / Sing-box / VP-Core / Meow / Xray / Shoes）、Rhai 脚本引擎、分流路由与进程管理等 24 个模块作为纯 Rust 库标准导出；
  - 斩断全部逆向视图耦合，GUI 模块被严格约束在 `feature = "gui"` 条件编译下；
  - 完美支持 `cargo check --no-default-features` 纯无头极速构建，适用于路由器、服务器与容器守护运行。

### 🔌 原生跨端：C-ABI 动态/静态库导出 (FFI)
- **多语言与移动原生环境支持**：
  - `Cargo.toml` 开启 `["rlib", "cdylib", "staticlib"]` 复合编译输出，可直接生成 `vproxy.dll` / `libvproxy.so` / `libvproxy.dylib` 与静态归档库；
  - 提供标准 C 头文件 [`include/vproxy.h`](include/vproxy.h)，标准化导出版本查询、订阅解析、节点计数、6 大内核配置编译及阻塞 TCP 延迟测速等原生 C 接口；
  - 新增独立 Python ctypes 测试验证脚本 [`examples/ffi_demo.py`](examples/ffi_demo.py)，全面打通 Android (JNI)、iOS (Swift/Obj-C)、鸿蒙 (C/NAPI) 与动态语言脚本的跨端调用能力。

### 💻 实用命令：全新无头 CLI 子命令体系
在命令行模式下提供强大便捷的实用子命令，支持标准管道流处理与格式转换：
- **`vproxy export`（多格式转换与导出）**：
  - 支持将订阅链接、本地文件或单行 URI 快速导出转换为指定格式：`clash` (Clash/Mihomo 代理列表 YAML)、`base64` (标准 Base64 订阅文本)、`uris` (单行链接列表) 以及 `json` (节点完整属性)；
- **`vproxy parse`（轻量快捷解析）**：
  - 快速解析订阅链接，支持彩色表格或原始 JSON 输出；
- **`vproxy compile`（一键内核配置编译）**：
  - 在无图形界面环境下，将节点配置直接编译为目标内核（Mihomo / Sing-box / VP-Core / Xray / Shoes / Meow）的高性能生产配置；
- **`vproxy ping`（极速网络连通性探测）**：
  - 命令行直接进行 TCP 握手测速。

### 🎨 细节体验与分发打包
- **全局字符串常量收敛架构 (`src/constants/`)**：
  - 采用模块化目录拆分法创建 `src/constants/` 体系（`brand`, `network`, `platform`, `proxy`），消除全模块硬编码魔法字面量，统一重导出；
- **老版本平滑无缝升级机制 (Dual-Publish Compatibility)**：
  - Windows/Linux/macOS CI 流水线引入镜像双发机制，在产出 `vproxy-*` 资产的同时自动镜像发布 `vpn-parser-*` 兼容资产与双份 SHA-256 哈希，保障老版本客户端检查更新零 404；
  - Inno Setup 安装向导自动终止旧进程树与常驻内核，精准寻址历史目录全量平迁 `data/` 资产并接管注册表开机自启；
  - Linux deb 与 rpm 元数据引入 `replaces/conflicts` 与 `obsoletes` 规范，实现包管理器原生平替老版本；
- **仪表盘对称美学**：
  - 微调仪表盘「链式代理」卡片高度增加 7px（88px -> 95px），使其与相邻的「分流规则」及「系统服务」卡片高度完美对齐；
- **全平台安装包升级**：
  - Windows Inno Setup 安装包、便携绿色版 Zip、Linux deb/rpm/AppImage、macOS Universal DMG 及 Scoop 清单同步迁移至 `vproxy` 标准。

---

# 🚀 VPN Parser v1.15.21 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.21**！本版针对现代代理内核架构演进与网络双栈路由进行了全面升级，彻底修复 **Mihomo 1.19+ 链式代理与跨源节点预热注入 (#7)**，并补齐 **VP-Core Hysteria2 IPv6 双栈与 UDP 转发支持 (#6)**：

### 🔗 代理路由：Mihomo 1.19+ 链式代理架构重构与跨源节点注入 (#7)
- **适配 Mihomo 1.19+ `dialer-proxy` 链式代理体系**：
  - 彻底淘汰已在 Mihomo v1.19+ 中被废弃并导致内核报错崩溃的 `type: relay` 策略组定义（`unsupported type: The group [CHAIN-2HOP] with relay type was removed`）；
  - 全面迁移至现代 `dialer-proxy` 架构：在代理列表中动态生成带有 `"dialer-proxy": "<入口节点>"` 属性的出口代理 `"链式代理"`，并自动将其注入至 `PROXY` 选择器首位（Index 0），实现优雅原生的二跳中继转发；
- **跨源双节点预热与智能 Priming 注入**：
  - 修复链式代理的前置与后置节点来自不同订阅、或不在测速优选子集时被编译器遗漏丢弃的问题；
  - 运行时自动根据节点 UUID 从底层 SQLite 数据库精准加载实体对象并预热注入，确保跨订阅节点 100% 编译进候选池；
- **智能名称去重与节点复用**：
  - 链式代理入口/出口节点若与当前主选节点相同时，自动复用既有节点名称，杜绝生成冗余的 `Node #2` 重复后缀副本。

### 🌐 内核编译：VP-Core Hysteria2 IPv6 双栈与 UDP 转发补齐 (#6)
- **IPv6 双栈路由全面打通**：
  - VP-Core 编译器全面注入根级 `ipv6: true`、TUN 虚拟网卡 `ipv6: true`、`address6: "fdfe:dcba:9876::1/64"` 以及 `fake-ip-range6: "fc00::/18"`；
  - DNS 模块支持 IPv6 upstream 与 IPv6 Fake-IP 范围，彻底修复 `ipv6.1ms.dog` 等纯 IPv6 双栈站点的路由访问；
- **协议级显式 UDP 代理标记**：
  - 为 Hysteria2、Hysteria、Tuic、WireGuard、VMess、VLESS、Trojan 等基于 UDP 或支持 UDP 转发的协议节点显式注入 `udp: true`，彻底根除 VP-Core 对 UDP 数据包静默丢弃的缺陷；
- **Hysteria2 端口跳跃 (Port Hopping) 支持**：
  - 订阅解析与导出全面支持 `mport` / `ports`（如 `20000-30000`），无缝绕过 ISP 针对 UDP 的 QoS 限速。

---

# 🚀 VPN Parser v1.15.20 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.20**！本版是一次重磅功能与架构性能升级：全面支持 **Clash Party 规范 YAML 声明式覆写** 与 **纯 Rust Rhai 脚本动态覆写** 双引擎，重构网络连接抽屉「未匹配规则」高辨识度筛选与 60 帧极速渲染性能，并精修版本说明 Markdown 弹窗视效：

### 🎛️ 覆写工作台：支持 Clash Party YAML 与 Rhai 脚本双引擎
- **Clash Party 规范 YAML 声明式覆写**：
  - **声明式静态扩展**：支持 `+rules`（顶部插入优先规则）、`rules+`（尾部追加低优先级兜底）、`dns!`（强制全量替换 DNS 块）等标准化深度合并语义；
  - **正则宏自动筛选候选节点**：支持在策略组中通过 `filter: "(?i)香港|HK"` 正则表达式宏，自动从全量节点池中智能筛选目标节点填充至对应组。
- **Rhai 纯 Rust 图灵完备动态脚本覆写**：
  - **轻量零 C 依赖引擎**：引入纯 Rust 编写的 Rhai 脚本解释器，相比传统 V8/QuickJS 节省 90% 体积与常驻内存，在低功耗路由器与嵌入式平台亦可原生秒跑；
  - **动态编程式收尾裁决**：支持 `fn main(config)` 或直接执行，可动态遍历、过滤倍率节点、插入优先级规则、重构策略组；
  - **指令级熔断沙箱防死循环**：内置 100,000 次操作数看门狗限制、字符串与数组内存容量保护，纯内存无外网/磁盘 IO 权限，脚本语法校验与运行时报错自动安全降级，绝不击垮内核启动。
- **现代化分段控件工作台**：
  - 「策略组」→「覆写配置」工作台顶部新增现代分段切换控件，支持在 YAML 声明式覆写与 Rhai 脚本覆写之间无缝切换；
  - 配备等宽代码编辑、行号支持、经典模板一键导入与独立大视口平滑滚动。

### ⚡ 网络连接与 DNS 审计：高辨识度筛选与 60 帧性能跃迁
- **实体化高辨识度筛选按钮**：
  - 将原不明显的纯文本 `selectable_label` 彻底重构为醒目实体按钮；
  - 具备警示琥珀金细描边、选中状态填充、鼠标手形光标悬停与展开/折叠动态指示，连接总数与筛选命中数实时联动透出；
- **消除 60 FPS 堆分配与即时计算瓶颈**：
  - 彻底去除每帧渲染循环中的 `to_lowercase()`、`to_string()` 等高频字符串分配，全面引入零分配 ASCII 字节切片比较；
  - 进程流量归集与排序延迟至对应 Tab 激活时按需计算，并增加渲染行数保护阈值，即使面对上千并发 P2P 洪峰依然稳定保持流畅 60 帧。

### 📖 版本说明弹窗：优雅排版修复与右上角关闭锚定
- **锁定 380px 黄金阅读视口**：彻底修复旧版长文本撑开弹窗至 100% 满屏的水平布局缺陷，统一规范为 380px 宽度卡片；
- **右上角 `✕` 关闭按钮严密锚定**：重构标题栏全宽子布局，确保关闭按钮严丝合缝位于卡片右上角；
- **Markdown 富文本流式换行**：统一列表符号、Badge 徽标与正文排版管道，字符与单词级自适应换行，底部并排提供「📋 复制说明」与「关闭」便捷操作。

### 🧹 现代化工程清理
- 彻底清理项目中遗留的历史 HTML 设计原型、临时脚本碎片与无用日志文件，仓库代码库更加精简健康。

---

# 🚀 VPN Parser v1.15.19 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.19**！本版重点在控制台状态卡片增设「活跃连接」快捷直达图标，并对底栏系统代理与 TUN 模式卡片进行了视觉净化微调：

### 🔌 状态卡片：新增「活跃连接」快捷入口
- **状态卡右上角直达图标**：在控制台主状态卡片内核管理图标旁新增「**活跃连接**」快捷图标（插头），点击直接滑出右侧「**网络连接与 DNS 审计**」抽屉；
- **连接态感知与动态计数**：图标悬停即时透出当前活跃连接总数与审计提示，有活跃流量时高亮强调色，无连接时沉稳收敛，洞察网络状态快人一步；
- **全功能连接审计体系**：抽屉内包含连接列表、进程带宽归集与实时 DNS 解析记录三大视图，支持按主机/进程一键搜索与精准批量断开。

### 🎨 仪表盘底栏：系统代理与 TUN 模式卡片视觉净化
- **移除右上角冗余齿轮图标**：彻底去除控制台底栏「系统代理」与「TUN 模式」卡片右上角重复堆叠的 17px 小齿轮，根除双入口视觉杂乱感；
- **保留左侧大图标高效直达联动**：完全保留点击卡片左侧图标（盾牌 / 火箭）直接滑出右侧「网络设置」抽屉的能力，配合鼠标手形指针、悬停加深背景与强调色描边高亮反馈，操作更直观顺手；
- **排版呼吸感回归**：卡片右侧回归单一明确的开关控件，文字与状态展示空间更加从容规整。

---

# 🚀 VPN Parser v1.15.18 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.18**！本版重点强化了网络测速弹框的直连与代理状态感知，并全面打通系统代理与 TUN 模式图标一键直达网络设置抽屉：

### ⚡ 网络测速：新增测速模式指示与动态指引
- **智能模式透出**：在网络测速弹框的「路由规则」下方增设「**测速模式**」状态行，实时识别代理运行状态；
- **状态感知与着色**：
  - **代理测速（代理运行中）**：亮起醒目 Apple 蓝（`#007AFF`），悬浮提示“*代理内核运行中：测速数据流经由当前节点代理出站转发*”；
  - **直连测速（代理未启动）**：呈现警示琥珀金（`#F59E0B`），悬浮提示“*代理内核未启动：测速数据流由本机网络直接连接测速服务器*”；
- **大表盘测速按钮协同提示**：左侧圆弧测速主表盘下方的「开始节点测速」大按钮同步动态透出当前走的是代理中继转发还是本机直连，消除用户认知模糊。

### ⚙️ 控制台底栏：系统代理与 TUN 模式图标一键直达网络抽屉
- **图标点击联动**：控制台底栏「系统代理」（盾牌图标）与「TUN 模式」（火箭图标）全面支持点击直接滑出右侧「网络设置」抽屉（DNS 协议与 TUN 虚拟网卡配置）；
- **悬停质感与手势增强**：鼠标悬停在卡片左侧图标区域时，图标圆角底色加深高亮并带有优雅强调色描边，光标切换为手形指针，并提示“*点击打开网络设置抽屉（DNS 协议与 TUN 虚拟网卡配置）*”；
- **独立开关防误触**：右侧启停开关与左侧图标事件物理隔离，保障高频开关代理时零误触。

---

# 🚀 VPN Parser v1.15.17 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.17**！本版重点强化了链式代理内核适配矩阵与防呆保护体系、全面重构测速实时速率图表，并消除终端代理启停卡顿与微距排版错位：

### 🔗 链式代理全内核能力矩阵与不支持内核禁用保护
- **全内核支持能力矩阵**：深度适配 Mihomo、Meow 及 VP-Core 内核的 Clash Relay 策略组标准，前置中继 ➔ 落地出口双跳级联加密转发；
- **不支持内核彻底禁用开启**：针对暂未接入级联中继架构的内核（Sing-box / Xray / Shoes），控制台链式代理开关自动进入灰度禁用态，光标展示禁止手势并拦截开启，配合悬停引导说明；
- **分流规则与动态切换安全回退**：分流模式下拉菜单中的「链式代理」在不支持内核下同步置灰；在控制台切换至不支持内核时自动关停链式开关并平滑降级至常规规则分流；启动内核时建立强制过滤门禁；
- **前后置一键清空与零断网热重载**：前置与后置节点按钮右侧增设清理垃圾桶，支持随时一键置空；清空任一节点时自动安全降级为常规单节点代理，杜绝自身回环死锁与内核崩溃，并通过 REST API 毫秒级热重载；
- **状态徽标智能识别**：双节点就绪时右上角亮起「生效中」，任一节点被清空时动态切换为「待选节点」，内核不支持时直观展示「内核不支持」。

### 📊 网络测速实时速率图表全面重构
- **下载与上传波形独立渲染**：下载与上传历史队列物理隔离存储，上传阶段不再覆盖冲掉下载波形，青色下载与紫色上传双波形同台优雅呈现；
- **双轴坐标刻度与水平参考线**：补齐 Y 轴速率刻度（Mbps 标识与虚线参考网格）及 X 轴时间刻度（0.0s ~ 3.6s 精准映射）；
- **鼠标交互指示游标与 HUD 数据卡片**：支持鼠标悬停动态游标、双曲线数据点焦点与浮动信息卡片，实时透出当前时刻的下载与上传速率；
- **顶部微距优化与出站节点切换**：拉开图表画布顶部间距，彻底根除顶栏标题对 Y 轴速率刻度的遮挡；测速弹框打通 `NodePickerTarget::Speedtest`，支持在测速界面随时换选节点。

### ⚡ 终端代理启停加速与微距布局精修
- **Win32 API 零进程跨越**：以底层 Windows 注册表原生 API 替换外部 `reg.exe` 子进程，消除点击「终端代理」时的主线程掉帧与冻结，Git 代理写入改为异步执行；
- **链式代理前置行微距优化**：前置行上间距优化收紧至 13px，卡片排版上下呼吸感更均衡紧凑；
- **仪表盘卡片严格等高约束**：第 3 行「策略组」卡片高度与同行的「分流规则」卡片高度由 143px 绝对列网格严格约束，消除底部错位。

---

# 🚀 VPN Parser v1.15.16 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.16**！本版针对控制台仪表盘与订阅管理交互进行了全面细节打磨，正式支持策略组调度抽屉节点卡片全功能右键菜单与双击切换、系统代理与 TUN 模式一键齿轮直达网络设置抽屉，并优化订阅列表对齐与状态卡呼吸间距：

### 🎛️ 调度方式抽屉：节点卡片右键菜单与双击切换
- **全功能右键上下文菜单**：策略组调度抽屉内的节点卡片全面支持右键交互，提供「🚀 设为活动出口 / 设为活动节点」、「ℹ️ 查看详情」、「⚡ 测速节点」、「🛡️ IP 检测」、「📋 复制节点名称」、「📋 复制节点地址」及「🔒 锁定为出口（自动转手动）」等全套操作。
- **模式智能衔接**：在自动调度模式（延迟选优/负载均衡）下右键设为出口或锁定出口，系统自动将该策略组无缝切为「手动指定」并应用生效。
- **双击直达出口**：双击任意非活动节点卡片即可快速切换出口，免除多步操作。
- **卡片提示增强**：悬浮 Tooltip 补充右键与双击快捷指引，并精准标注当前活动出口状态。

### ⚙️ 控制台仪表盘：网络设置齿轮直达
- **系统代理 & TUN 模式卡片齿轮**：控制台底部的「系统代理」与「TUN 模式」卡片右上角增加轻量设置齿轮图标，鼠标悬停具备柔和衬底与指向手势反馈，点击一键唤起右侧网络设置抽屉（DNS 协议与 TUN 虚拟网卡配置）。

### 📐 视觉排版与交互体验精修
- **订阅源列表行垂直居中**：订阅源表格各列单元格统一实行左右排版与垂直居中对齐（`row_h = 40px`），彻底解决进度条与文本在纵向上高低不一的参差感。
- **订阅源全行空白右键菜单**：优化网格内部命中测试与交互事件响应范围，整行任意空白区域（列间距、尾部余白）均可直接右键弹出操作菜单，告别必须精确寻找文字右键的痛点。
- **状态卡片元素微距优化**：拉开控制台状态卡片国旗地区方块与出口 IP/节点名称的横向间距，并增大右上角连接状态文本与呼吸绿点的安全间距，避免紧密挤压。

---

# 🚀 VPN Parser v1.15.15 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.15**！本版对分流规则系统与 DNS 解析策略进行了重大增强，全面内置全量 `.cn` 直连与国内高防 WAF 域名直连，杜绝国内网站误走海外代理触发 `ERR_SSL_VERSION_OR_CIPHER_MISMATCH` 协议握手错误，并强化端口占用诊断与残留孤儿内核清理能力：

### 🛡️ 根治境内网站 WAF 阻断与 SSL 协议错误
- **全量 `.cn` 顶级域名直连**：参考 Shadowrocket、Surge 等成熟客户端标准，内置推荐分流与智能分流前置规则引入 `DOMAIN-SUFFIX,cn,DIRECT`，秒级放行所有 `.cn` 站点，彻底解决因 `GEOIP,CN,no-resolve` 导致的漏网走代理问题。
- **高防社区与 WAF 专属保底直连**：内置对吾爱破解（`52pojie.cn`）、知道创宇云安全高防（`yunaq.com`、`jiasule.com`）等易受海外机房 IP 拦截站点的专属直连策略，杜绝因 WAF 阻断下发非标 TLS 重协商导致的 `ERR_SSL_VERSION_OR_CIPHER_MISMATCH`。
- **境内权威 DNS 分流强化**：`nameserver-policy` 同步补充 `+.cn` 与 `+.52pojie.cn` 绑定境内权威 DNS（阿里、腾讯 DoH/UDP），确保 100% 解析出大陆最佳 CDN 节点，避免 DNS 海外污染。

### ⚡ 端口占用诊断与进程精准收容
- **占用进程明细透出**：代理端口被占用时通过系统网络套接字逆查并提示具体的占用程序名称与 PID（如 `占用进程: mihomo.exe [PID: 1234]`），告别盲猜。
- **孤儿内核精准清理**：多路径加权判定本程序内核实例，避免盲杀第三方代理工具，多轮重试阶梯退避释放端口。

---

# 🚀 VPN Parser v1.15.14 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.14**！本版正式将“未分组”全面升级重命名为“导入节点”，数据库既有数据自动平滑迁移，并联动更新所有筛选、编辑与清空交互：

### 🏷️ 全面重命名为「导入节点」
- **清晰规范命名**：本地单节点与剪贴板导入节点池统一展示为「导入节点」，出处语义更加直观规范。
- **平滑兼容迁移**：数据库初始化与版本升级时自动将历史默认名称“未分组”无损迁移为“导入节点”，若用户已自定义修改名称则完全予以尊重保留。
- **下拉筛选与检索支持**：节点池订阅源下拉菜单首位展示「导入节点」，搜索框智能支持“导入节点”、“未分组”、“自建”、“剪贴板”多关键字匹配。
- **右键维护与表单联动**：右键菜单专属操作升级为「🗑️ 清空导入节点」，弹窗标题同步调整为「编辑导入节点 / 本地节点池」。

---

# 🚀 VPN Parser v1.15.13 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.13**！本版支持重新启动后自动记住上次选中的代理节点、未分组作为一等公民订阅源常驻并支持自由重命名与编辑、导入节点池全流程免网络拉取，并补全节点池中未分组与剪贴板自建节点的筛选入口：

### 📌 记忆选定节点（重启自动恢复）
- **自动恢复记忆**：重新启动软件或进行管理员提权交接时，自动从数据库恢复上次选用的活动节点，不再默认回退到列表首个节点。
- **全交互路径覆盖**：卡片单击、右键设为活动节点、出站切换、延迟选优、负载均衡以及自动锚点选择均自动同步持久化。
- **仪表盘零闪烁**：首轮节点异步加载完成前直接利用记忆名称预先渲染状态卡，彻底消除启动时的文案跳闪。

### 📋 未分组常驻订阅源 & 自由重命名编辑
- **一等公民订阅源**：未分组自建节点池作为独立条目常驻在「订阅源」列表中，支持点击查看节点列表与成活率。
- **自由编辑与持久化**：支持对未分组源进行重命名（如改为“我的自建节点”）与添加备注，修改自动持久化并跨重启生效，全局节点卡片与筛选下拉框联动展示自定义名称。
- **安全节点清空**：右键菜单提供专属「🗑️ 清空未分组节点」功能，清理节点时保留源配置定义。

### ⚡ 本地导入订阅源全面免网络拉取
- **批量拉取过滤**：「拉取全部」、后台定时自动拉取及代理拉取均自动过滤本地导入源，不再发起无意义的网络请求。
- **界面友好提示**：订阅源列表中展示「本地导入」与「无需拉取」标识，右键菜单禁用拉取操作并提示无需拉取。

### 🔍 节点池「未分组 / 自建节点」筛选
- **补全下拉筛选项**：节点池页面的订阅源下拉菜单新增「未分组 / 自建节点」选项，支持输入搜索，快速定位所有剪贴板导入或无所属订阅的单节点。

---

# 🚀 VPN Parser v1.15.12 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.12**！本版支持系统代理免停秒级热切（0 重启内核、零断流）、根治模式切换后刷新跳回关闭与竞态问题，并全面调优高延迟海外节点连通性体验：

### ⚡ 系统代理免停秒级热切（0 重启内核、零断流）
- **无感秒级开关**：运行中开启或关闭系统代理不再重启内核进程，仅通过 WinINET 注册表原子操作与系统广播即时生效（5~10ms），所有已建立连接零中断。
- **状态即时联动**：开关状态与底栏、状态卡毫秒级双向同步，避免无谓的内核重置开销。

### 🛡 根治开关跳回与刷新关闭（P0 竞态消除）
- **消除保存竞态**：修复 `ProxyConfigSaved` 回调中提前触发 `reload_proxy()` 导致内存中旧模式反向覆盖 UI 的严重竞态缺陷。现在仅在热切换或应用完成后同步配置，杜绝开关拨动后反弹跳回。
- **仪表盘开关键防抖**：底栏模式开关增加忙状态拦截守卫，防止连续快速点击造成并发任务冲突。

### 🌐 海外高延迟节点连通性验证调优
- **延长时间预算**：将后台连通性验证超时从 3s 提升至 6s，并加入握手重试保护，有效解决 300ms+ 海外高延迟节点因初始握手未完误入降级/失败状态的问题。

---

# 🚀 VPN Parser v1.15.11 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.11**！本版根治"运行中开关 TUN 只落库不生效"、默认管理员启动，并升级内核 v1.3.1 根除"TUN 开启后整机断网"：

### 🔧 运行中开关 TUN / 系统代理只落库不生效（P0 根治）
- **病根**：仪表盘模式开关保存配置时同步置位 `proxy_busy`，紧跟其后的 `!proxy_busy` 守卫永远为假，`apply_proxy_mode_change` 从未执行；而 `reload_config` 对运行中的非 Mihomo 内核（VP-Core 等）只更新内存 options —— **TUN 开关只落库、内核毫不知情**，界面上显示已开启、实际仍是旧模式；
- **修复**：`save_proxy_config` 检测到工作模式变化时登记待应用标记，保存成功（busy 回清）后统一走热切换 / 整进程重启；仪表盘开关、网络抽屉"保存网络配置"、命令面板全入口覆盖，保存失败自动丢弃标记（未落库的模式不被应用）。

### 🛡 配合 VP-Core v1.3.1：TUN 整机断网根除
- 内核侧 DNS 上游（DoH / DoT）裸拨号与出站套接字源 IP 未绑定，auto-route 下全部流回 TUN 自身形成回环（内核日志刷 `198.18.0.1` 源流量、节点拨号超时）；**升级到内核 v1.3.1** 后出站统一 `UNICAST_IF + 源 IP 显式绑定`，ECH 被拒也不再判死连接，详情见 VP_Core v1.3.1 发布说明。

### ⚙️ 默认管理员启动
- **新装默认以管理员权限运行**（TUN 虚拟网卡模式需要）：首次启动弹一次 UAC，取消则本次普通权限运行、下次再试；老用户已保存的设置原样保留。

### 🧹 体验修复
- **网络医生检测不再闪 PowerShell 控制台窗**：TUN 网卡检测子项补 `CREATE_NO_WINDOW`。

---

# 🚀 VPN Parser v1.15.10 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.10**！本版支持分流出站模式（规则 / 全局 / 直连）运行中免停热切、打通 Mihomo / VP-Core / Meow 外部控制器 PATCH 动态热调机制、彻底移除停止代理阻断限制：

### ⚡ 运行中出站模式免停秒级热切
- **规则 / 全局 / 直连动态免停切换**：
  - 在仪表盘“出站模式”胶囊卡片或规则配置子页点击切换模式时，直接通过内核外部控制器 `PATCH /configs {"mode": "..."}` 动态热调；
  - 彻底移除以往“请先停止代理后再切换分流模式”的阻断拦截，切换耗时仅 5~15ms；
  - **既有网络连接无感不中断**：已建立的 TCP / UDP 流不受影响，后续发起的新连接立即遵循新出站模式。
- **Mihomo / VP-Core / Meow 全面支持**：
  - **Mihomo**：原生完全支持 Clash REST PATCH 控制器；
  - **VP-Core**：内核底层打通 `clone_with_mode` 路由器原子热换与 `PATCH /configs` 接口，且提供配置更新重载兜底；
  - **Meow**：同样基于 Clash 控制器规范实现极速热切。
- **启动配置与运行时一致性**：
  - 修复历史编译器中硬编码 `"mode": "rule"` 的问题，启动生成的配置文件初始 `mode` 精确反映用户选定的分流模式。

---

# 🚀 VPN Parser v1.15.9 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.9**！本版新增系统设置“清理”独立 Tab 支持历史残留一键释放、全面解决 VP-Core Windows 原生 TUN 模式环路死循环、根治节点同义别名冲突导致的启动崩溃，并优化了 TUN 吞吐与 Fake-IP 短路防护：

### 🧹 系统清理抽屉（安全分级扫描与一键释放磁盘空间）
- **系统设置新增“清理”独立 Tab**：
  - 自动扫描并分级呈现系统各类运行时残留文件，展示总文件大小与细分类目统计；
  - **历史版本程序与安装残留**：扫描清理历史升级或覆盖安装保留的旧版执行文件镜像（`.old` / `.bak`）及 Inno Setup 安装向导暂存文件（`is-*.tmp`）；
  - **在线更新安装包暂存**：扫描清理 `data/updates/` 下已完成安装的历史 `.exe` / `.deb` / `.rpm` 离线包与校验文件；
  - **历史旧日志与临时文件**：清理历史滚动旧日志（`startup.log.1`、`*.log` 备份）及非关键临时缓存，当前运行中的实时日志得到完备保护；
  - **历史配置与数据快照**：支持清理 `data/backups/` 下积累的旧配置快照，释放宝贵磁盘空间。

### 🔌 VP-Core Windows 原生 TUN 路由环路防御与网络自愈
- **真实物理网卡路由探测（杜绝 `ERR_TUNNEL_CONNECTION_FAILED`）**：
  - 弃用容易选到虚拟 Wintun 网卡的 `GetBestInterface`，改为通过 Windows 原生路由表 `GetIpForwardTable` 精准探测物理网关适配器出站网卡（`IfIndex`），并排除 `198.18.0.0/15` Fake-IP 网段；
  - 彻底杜绝 TUN 模式下出站流量陷入自身虚拟网卡的死循环与 3000ms 超时。
- **本地回环免网卡绑定**：
  - 对 `127.0.0.1` 与 `::1` 本地回环接口豁免网卡绑定，确保 IPC、单元测试及本地控制器流量通畅无阻。

### 🛡️ 节点同义别名字段去重与启动防崩溃治理
- **消除 `duplicate field server_name` 崩溃（退出码 1）**：
  - 在内核配置反序列化前新增别名归一化处理（`sanitize_proxy_aliases`），对 `server_name` / `servername` / `sni` / `server-name`、`skip-cert-verify` / `allowInsecure`、`client-fingerprint` / `fp`、`alterId` / `alter_id` 等并存的同义字段彻底去重收敛；
  - 客户端配置编译器（`VpCoreCompiler`）与节点导出层（`normalize_vmess`, `normalize_vless`, `normalize_trojan`, `normalize_hysteria2`）同步增加严格去重保障，防止任何重复别名流入内核配置。

### ⚡ 性能调优与 Fake-IP 优化
- **TUN Fake-IP 归属地查询短路拦截**：
  - IP 归属地与风险查询模块遇 `198.18.0.0/15` 虚拟网段直接短路拦截，不再向公网发起无效 HTTP 探测；
- **TUN MTU 性能调优**：
  - 默认 TUN MTU 调优至 9000，显著提升巨型帧传输与高吞吐网络环境下的代理转发性能。

---

# 🚀 VPN Parser v1.15.8 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.8**！本版全面构筑 GEO 规则“三道防线”体系打破损坏误判死循环、彻底消除 UI 文本截断双提示框、根治 VP-Core TUN 网卡序号累加，并原生集成 Scoop 极速安装与自动发版同步：

### 🛡️ GEO 规则三道防线体系（彻底根治误报与误删死循环）
- **第一道防线：自愈诊断与隔离（打破死循环）**：
  - 精准区分“规则分类不存在”与“文件物理损坏”，遇到 `not found in geosite.dat` 或类别未找到错误时，**绝不误删良性规则库**；
  - 弹出清晰精准的引导提示，彻底消除以往“下载成功 -> 启动报损坏 -> 自动误删 -> 重新下载”的死循环。
- **第二道防线：MihomoCompiler 编译期安全过滤（主动防御）**：
  - 基于 Protobuf Wire-Format 极速检索本地 dat 库分类，对未知或缺失的 `GEOSITE` / `GEOIP` 规则自动跳过，保证生成的配置永远不被内核拒启；
  - 对用户自定义追加规则（`override_yaml`）与 `nameserver_policy` 同步增加安全存在性守卫。
- **第三道防线：订阅规则提取与导入清洗（入口防御）**：
  - 提取 Clash 规则时，自动将 `GEOIP,LAN` 规范化为 `GEOIP,private`；
  - 在规则提取、原生 YAML 块提纯、剪贴板导入及 IR 中间表示转换的全链路上，自动清洗并剔除未知/缺失标签。

### 🎨 UI 体验优化
- **根治鼠标悬停双重提示框（Dual Tooltip）**：
  - 针对 egui 0.31 的 `Label::truncate()` 机制进行全量审计；
  - 清理网络卡片、状态卡、活动连接列表、DNS 解析面板、流量监控排行、节点卡片中冗余挂载的同名 `.on_hover_text(...)`，彻底杜绝双层重叠气泡。

### 🔌 VP-Core TUN 网卡与设备治理
- **根治网卡序号递增（`vpcore-tun 2`, `3`...）**：
  - Windows Wintun 驱动初始化时显式绑定静态确定性设备 GUID（`0x7670636f_7265_7475_6e30_303030303031_u128`）；
  - 每次开关 TUN 始终复用同一固定网卡设备，网卡名称永远锁定为 `vpcore-tun`。

### 📦 Scoop 包管理器集成与自动发版
- **Scoop 官方/直连单行安装（方案 A）**：
  - 根目录内置 `vpn-parser.json` 清单，用户无需额外添加第三方 bucket，直接通过 GitHub Raw URL 即可一行命令安装并自动持久化 `data/` 目录；
  - 在 `.github/workflows/windows.yml` CI 发版流中增加自动化任务，每次发布 Release Tag 自动提取便携包 SHA-256 并同步更新清单至 `main` 分支。

---

# 🚀 VPN Parser v1.15.7 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.7**！本版聚焦测速链路的正确性、安全与速度：节点指纹全面升级、API Token 收紧、测速并发重构（修复死锁）与预筛提速，并修复了 OpenWrt .apk 打包：

### 🔒 正确性与安全
- **节点指纹升级 v2**：
  - 指纹从「协议|服务器|端口|凭据片段」升级为对**全量规范化连接配置**的 SHA-256——SNI、WebSocket path、gRPC service、Reality 公钥/ShortID、flow、ALPN 等传输参数全部参与；
  - 同服务器同凭据但传输参数不同的节点不再被误判重复而丢失；展示名 / 备注不参与指纹；「字段为空串」与「字段缺省」视为等价；
  - 指纹运行时现算、不落库，升级无需迁移。
- **API Query Token 收紧**：`?token=` 仅允许只读导出接口（`/api/export/*`，订阅链接进浏览器/客户端的合理场景）；其余全部 GET 一律要求 `Authorization: Bearer` 头——防止 token 经浏览器历史 / 访问日志 / Referer 泄露后被拖走全量节点凭据。
- **日志脱敏**：
  - API 访问日志只记 method + path，不再记录完整 URI（导出链接的 `?token=` 永不落盘）；
  - 拉取订阅的日志与失败状态抹除 URL query 后才落盘（订阅 URL 常内嵌付费 token）。

### 🚀 测速稳定性与速度
- **测速重构为固定 Worker 池**：TCP 预筛改为有界任务队列 + 固定 worker，在途探测恒 ≤ 并发数——万级节点不再一次性创建全量等待任务及其携带的节点副本；附带 2000 节点多线程回归测试（修复了重构中间版本引入的生产者-消费者死锁）；
- **TCP 预筛超时独立封顶**（Standard 1.5s / Deep 2.5s）：预筛只是一次 SYN，不再沿用内核测速超时（用户可设 5s）——死节点密集的大库第一阶段耗时直接减半以上；内核真实握手阶段超时不受影响；
- **DNS 预解析阶段进度可见**：域名多的池子在预筛真正开始前就能看到计数变化，不再长时间纹丝不动。

### 📦 OpenWrt .apk 打包修复
- 修复 `pipefail` 下 `grep -q` 探测遇 SIGPIPE 必挂、导致历届 CI 发版全部静默跳过 .apk 的问题；apk-tools 构建同步启用 help 并补齐 lua5.3 依赖；
- **本版本起 GitHub Release 资产将包含 OpenWrt 25.x .apk 包**（x86_64 / aarch64_generic + LuCI 面板）。

---

# 🚀 VPN Parser v1.15.6 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.6**！本版带来全新的三维度流量统计抽屉、统一配置备份与全量迁移，以及系统代理 / TUN 运行中热切换（不断连接），并新增管理员启动与开机自启动能力：

### 📊 全新流量统计抽屉（节点 / 域名 / 软件进程）
- **一键呼出**：上传 / 下载速率卡片右上角新增迷你柱状图统计入口，点击右侧滑出流量统计抽屉，并自动定位到对应方向（下载优先 / 上传优先）排序；
- **三个维度排行**：节点流量统计 / 域名流量统计 / 软件进程流量统计，一行一个条目，直观回答"流量都跑给谁了"；
- **实时增量统计**：每拍增量累加累计上下行流量，活跃条目带绿点指示并显示实时上下行速率与活跃连接数；
- **排行可视化**：Top 1 / 2 / 3 金银铜排名徽标、相对最高值进度条对比、占比百分比；
- **排序与检索**：综合 / 下载优先 / 上传优先三种排序（并列按连接数、再按名称稳定序），支持按节点名/协议/服务器、域名、进程名关键词搜索；
- **概览与清理**：顶部三列概览卡（累计总流量、维度特有中卡、实时活跃连接），各维度独立清空统计。

### 💾 统一配置备份与全量迁移（Unified Profile）
- **统一 Profile Schema v1**：订阅源集合、自定义节点（协议归一化）、统一分流路由 / DNS / TUN / 模式、软件全局偏好一次性归一化抽象；
- **一键备份**：导出完整 YAML 配置至 `data/backups/` 目录并自动复制到剪贴板；
- **完整还原**：从本地文件选择统一配置文件导入，无损恢复全部配置；
- 设置页新增「统一配置备份与全量迁移」专属区块与状态反馈。

### 🚀 系统代理 / TUN 运行中热切换（不断连接）
- **代理运行中改 TUN / 系统代理不再重启内核进程**：
  - Mihomo：`PATCH /configs` 只提交 tun 段差量，内核即时创建 / 删除 Wintun 网卡与路由；
  - VP-Core：重新编译全量配置后 `PUT /configs` 热重载，内核按 tun.enable 差量同步入站；
  - 其余内核（SingBox / Xray / Shoes / Meow）无运行时 TUN API，自动安全回退整进程重启；
- 热切换生效后就地更新运行状态（进程未重启、已建立连接不中断）；TUN 状态变化后出口归属自动静默复核一遍。

### ⚙️ 以管理员方式启动 + 开机自启动
- **以管理员方式启动软件（TUN 模式推荐）**：在窗口创建前完成提权决策，UAC 批准后由提权实例直接接管（普通实例不闪窗）；取消 UAC 时本次会话内提示"以普通权限运行"，不再重复弹窗；
- **开机自动启动**：同步 HKCU Run 注册表键（无需提权），每次启动自动对账，软件挪动位置后自动跟进当前 exe 路径；设置开关保存即时生效；
- 设置页新增两个开关及本次会话提权状态提示。

### 🌐 网络抽屉与内核兼容性
- 系统代理 / TUN 两种接管方式合成单行胶囊分段选择器，与出站模式胶囊同构；
- Linux 环境自检：GNOME gsettings 全局代理可用性与 CAP_NET_ADMIN 权限就绪状态实时提示（含授权命令指引）；
- VP-Core 编译器同样注入境内 DoH 污染免疫规则（GEOSITE,google/youtube 置于首条 GEOIP,CN 之前，随内核 geosite.dat 自动下载直接生效）。

### 🎨 仪表盘视觉修复
- 修复上传 / 下载速率卡片：统计按钮与标题行间距过大、波形图被推出卡片裁切显示不全的问题（区块间距全部显式化，波形图按剩余空间自适应填满）；
- 修复状态卡片右上角状态圆点与内核管理图标贴死、缺少间距的问题。

---

# 🚀 VPN Parser v1.15.5 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.5**！本版默认启用了全新打造的「控制台简易模式」，对界面进行了深度视觉去噪与比例重构，升级了单行胶囊调度器，并彻底根除了多菜单切换的页面闪烁问题与标题栏交互体验：

### 🖥️ 控制台简易模式（Compact Mode）与极简重构
- **默认启用简易模式**：
  - 新安装与默认启动全面采用极简高效的「简易模式」（可在「系统设置 - 外观」中自由切换为「完整模式」）；
  - 移除了第 2 行监控图表，将高度合理回流分配给核心功能区，第 3 行卡片高度大幅扩展至 180px（外框 200px），界面开阔大气；
  - 核心状态卡片与网络速率卡片支持动态智能垂直居中算法，各类屏幕下元素均呈现黄金比例；
  - 简易模式下自动收起服务状态卡中的内核选择器，仅保留运行时长、组织归属与协议类型等关键信息。
- **全局视觉降噪与冗余精简**：
  - **服务状态**：移除「直连实测 / 经代理实测 / 检测中」等冗余峰值标签，保持纯净；
  - **分流规则**：移除右上角「命中 0 次」标签；
  - **出站模式**：移除右上角「当前 · 规则 · 订阅模式」及底部长段描述，三段胶囊居中展示；
  - **策略组**：移除右上角「共 9 个」计数文本；
  - **活动连接**：移除标题右侧「0 条」微标。

### 🧭 单行胶囊分段策略组调度抽屉
- **极简 Segmented Capsule 交互**：
  - 策略组配置抽屉中原 2×2 网格的「延迟选优、故障转移、负载均衡、手动指定」重构为现代单行胶囊分段条；
  - 苹果微晶质感背景容器与高亮切换动效，点击即时下发调度策略，操作行云流水。

### 📦 订阅源界面纯净化清理
- **移除顶部大型度量看板**：彻底删除源启用率、源可用率、订阅源池、累计解析节点等复杂看板卡片，还列表以清爽；
- **移除冗余 Gist 操作入口**：删除第二行操作栏的「Gist 节点」与「Gist 配置」按钮；
- **净化表格状态与拉取信息**：表格不再输出「ok」、「content unchanged」、「连续超时 N 次」等冗长文字，仅保留纯净的启用/停用与警告徽标；移除最近拉取列的「最近解析 N」文本。

### ⚡ 菜单流畅切换与原生标题栏优化
- **消灭页面切换全屏闪烁**：
  - 修正侧边栏 Tab 状态前置更新，消除 1 帧视图滞后与顿挫；
  - 移除顶层动态 ID Salt 包装，消除切换时子组件几何重排，并取消多余的 repaint 重绘；
- **原生拖拽与双击全屏**：
  - 优化标题栏事件捕获，恢复即按即拖的 Windows 原生窗口拖动响应；
  - 标题栏双击 400ms 内平滑在最大化与原始窗口尺寸之间切换。

---

# 🚀 VPN Parser v1.15.4 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.4**！本版重点攻坚并修复了 SSR 协议层加密时序缺陷与 ECH (Encrypted Client Hello) 全链路支持，通过了 10 个真实生产节点的严苛连通性实测：

### 🔒 ECH (Encrypted Client Hello) 全链路原生打通
- **RFC 9180 HPKE 规范对齐**：
  - 彻底修复内核中 HPKE 自实现算法的标签与扩展缺陷（对齐 RFC 9180 A.1.1 官方测试向量），解决 Cloudflare 边缘服务器拒绝解密握手的问题；
  - 完善 `ServerRejectedEncryptedClientHello` 动态重试机制与服务器 ECH Retry Config 实时缓存更新；
- **VLESS / Trojan 懒握手与 ECH 订阅参数解析**：
  - 支持 `ech=<query_server_name>+<doh_url>` 格式的 ECH 订阅参数解析与配置导出；
  - 针对 Cloudflare Worker 等边缘环境实现 VLESS 首帧懒握手（Request Header 与应用载荷同帧打包发送），根除早期握手死锁与空帧超时；
  - 客户端配置导出模块原生适配 `ech-opts`（支持 enable/query-server-name/doh）。

### ⚡ ShadowsocksR (SSR) 收发路径时序重构
- **矫正混淆层与流加密处理顺序**：
  - 修复 `tls1.2_ticket_auth` 混淆层误先被流密码（`chacha20-ietf` / `rc4-md5`）加密成乱码的倒置缺陷；
  - 发送路径规范为：协议分帧 → SS 流加密 → TLS 记录封装（ClientHello 保持明文，`[IV]+密文` 正确封装入 0x17 记录）；
  - 接收路径规范为：TLS 解帧 → 写入 SS 流缓冲区 → 提取 IV → 流解密，全面保障多混淆与多密码算法节点的稳定连通。

---

# 🚀 VPN Parser v1.15.3 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.3**！本版重点提升了节点来源可识别性，统一了全应用卡片视觉风格，并优化了分流解析与 Hysteria 1 协议兼容性：

### 🏷️ 节点卡片订阅源展示与视觉全局统一
- **节点卡片全场景订阅源微标**：
  - 在所有节点卡片（节点池、代理选择、策略组调度抽屉、订阅源弹框）第二行新增专属微晶胶囊风格的“订阅源”微标，内嵌专属订阅盘图标；
  - 针对剪贴板导入或自建无源节点，贴心标为“未分组”，节点出处一眼可见；
  - 采用动态宽度排版，超长订阅名称平滑截断，并支持悬停气泡查看完整订阅源名称。
- **全应用节点卡片与容器视觉统一**：
  - 统一“节点池列表”、“代理可用节点”、“策略组切换抽屉”与“订阅源节点弹窗”四大界面的卡片排版与行间距；
  - 将代理管理节点卡片网格统一嵌入 `panel_frame()` 晶体背景容器，消除视觉悬浮与层级差异；
  - 统一卡片悬浮发光边框圆角（10px）与网格行间距（4px），带来像素级精致质感。

### 🌐 分流解析修复与 Hysteria 1 全面兼容
- **恢复国内域名直连极速解析**：
  - 纠正 `GEOIP,CN` 规则强制追加 `no-resolve` 导致的非典型国内域名跳过本地 DNS 解析、漏网穿透至远程代理的问题，恢复国内网站秒开与极速直连；
- **Hysteria 1 协议规范化与平滑兜底**：
  - 完善 Hysteria 1（`hy1`）节点在客户端中的解析与参数重构，支持 `skip-cert-verify` / `allowInsecure` 证书跳过透传；
  - 在内核路由器中完善 Hysteria 1 协议的平滑降级机制，自动调度支持该协议的内核（Mihomo）完成测速与代理转发，确保各类老版本节点畅通无阻。

---

# 🚀 VPN Parser v1.15.2 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.2**！本版深度重构与优化了核心代理启停链路，启动延迟降幅超 90%，实现毫秒级瞬间启停体验，并修复了自定义端口重置与卡片视觉布局问题：

### ⚡ 核心启停性能极致优化（毫秒级极速响应，告别卡顿）
- **内核规则引擎与启动性能飙升（启动耗时降幅超 90%）**：
  - 深度优化 `VP-Core` 规则引擎，将域名树 `DomainTrie` 升级为 $O(1)$ 哈希索引并引入流式规则批处理合并，根除 24,000+ 域名规则二分平移构建的巨大内存拷贝瓶颈；
  - 2.4 万条规则编译耗时由 **1145ms** 直降至 **79ms**（提升 14.5 倍），内核冷启动进入百毫秒时代；
  - 启动阶段配置快速路径流式扫描日志级别，避免两次完整反序列化巨型配置文件的开销；
  - 核心端口就绪检测与进程清理策略调优，点击“启动代理”瞬间完成就绪绑定。
- **停止代理瞬间响应**：
  - 彻底移除停止代理时无条件阻塞执行 PowerShell RunAs 脚本重置 DNS 的硬等待，仅在 TUN 模式残留时异步自愈，告别 2~3 秒停止等待；
  - 终端代理环境变量广播升级为非阻塞式的 Win32 `SendNotifyMessageW`，彻底杜绝 `SendMessageTimeoutW` 广播阻塞等待桌面无响应窗口引发的 2 秒硬等待；
  - 终端代理环境变量与 Git 全局代理配置解耦为后台异步任务，不再阻塞系统代理启动与停止的核心流程。

### 🛠️ 核心问题修复与细节调优
- **修复自定义代理端口重启后被重置为默认 9980 的问题**：
  - 彻底移除数据库读取时对旧版本 7890 端口的强制冲刷逻辑，用户将 Mixed 端口自定义为任意端口（如经典 Clash 7890 端口）保存后，重启软件将稳定持久化保留，不再异常重置回 9980；
  - 优化 GUI 启动流程：应用首帧直接同步载入已持久化的代理配置与自定义分流规则，彻底消除异步初始化首帧与默认配置的竞争。
- **仪表盘上传与下载卡片视觉平衡调优**：
  - 增加上传与下载卡片顶部留白边距（下移 14px），下移“上传”/“下载”标签、速率数值与累计流量文本；
  - 增大流量波浪折线走势图上下留白与振幅高度（38px），告别此前内容紧贴卡片顶部的紧凑感，卡片内部垂直比例更加居中协调、赏心悦目。

---

# 🚀 VPN Parser v1.15.1 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.1**！本版针对用户反馈的界面交互、抽屉排版与表格展现进行了全面深度优化与视觉重构：

### 🛠️ 界面交互与布局深度优化
- **网络设置抽屉布局修复与去重**：
  - 彻底解决点击系统代理 / TUN 模式图标打开网络设置抽屉时左侧文字被遮挡截断（“网络设置”变成“设置”）的问题，引入 Y 轴相交安全裁剪矩形，杜绝横向内容裁切；
  - 抽屉宽度自适应扩充至 `540~780px`，DNS 输入框改为响应式弹性布局；
  - 移除抽屉内部冗余重复的二级标题，垂直空间全部释放给核心网络配置项。
- **活跃连接与 DNS 审计抽屉 100% 满宽展示**：
  - 彻底消除抽屉右侧大片空白，活跃连接、连接进程与 DNS 审计三大表格全面引入自适应列宽分配；
  - 核心“目标地址”、“进程”与“查询域名”列动态吸收全部可用空间，配合原生像素级智能文本截断与悬停全量提示，长域名与目标 IP 清晰呈现。
- **订阅源列表行高与条纹背景对齐修复**：
  - 彻底修复订阅源列表中单元格内容超出单行条纹背景色的问题，各单元格高度真实反馈至 Grid 容器，行高随内容动态撑开，条纹底色 100% 完整包裹整行。
- **订阅源流量配额重构成“一条线”单进度条**：
  - 告别原本上下堆叠的双柱状图，将总额度与已用量重构为单条一体化进度线；
  - 进度底色代表总额度，填充高亮代表已用量，右侧标注已用百分比（根据剩余额度智能预警变色：蓝/橙/红）；
  - 下方单行紧凑展示 `已用流量 / 总额度 · 到期日`，整行视觉更加整洁对称。
- **大幅放宽订阅源列表「名称」列展示宽度**：
  - 名称列宽度由原先狭窄的 `55~95px` 翻倍扩展至 `120~240px`，中长机场订阅源名称完整舒展呈现。

---

# 🚀 VPN Parser v1.15.0 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.15.0**！本版重磅首发集成纯 Rust 原生全协议极速代理内核 **VP-Core**，全面优化内存与高并发调度，同时重构活跃连接与审计抽屉、自适应高 DPI 布局，并完善 GitHub 更新通道：

### ✨ 新特性与核心升级
- **重磅集成 VP-Core 全协议极速 Rust 代理内核**：
  - 官方深度集成纯 Rust 现代化代理内核 `VP-Core`（https://github.com/mateo-ki/vp_core）；
  - 支持主流协议全覆盖（Trojan, VLESS Reality/Vision, VMess AEAD, Shadowsocks, Hysteria 2, Snell 等）；
  - 深度集成原生 TUN 模式与 Fake-IP 域名劫持、自动路由下发；
  - 极致内存优化：全面接入 `mimalloc` 内存分配器、工作集自动修剪、GeoSite/GeoIP 零拷贝 mmap 与流式按需解码、域名 Trie 前缀剪枝与规则智能合并，运行内存大幅压降。
- **活跃连接与 DNS 审计抽屉全面焕新**：
  - 修复活跃连接抽屉顶栏布局与多余文字冲突，右上角关闭按钮精准靠右对齐；
  - 抽屉内容区全宽自适应拉伸（760~1400px），告别右侧大面积空白；
  - 连接列表、活跃进程与 DNS 审计三大表格全面引入水平滚动保护与长域名/IP 智能截断，确保 7 列网络明细在任意屏幕缩放下完整呈现。
- **关于菜单高 DPI 按钮显示优化**：
  - 针对 Windows 1.2x 等高 DPI 缩放场景，增大按钮槽位与行高留白，彻底解决“安装包详情”和“本机路径”操作按钮（打开/复制）文字边缘被截断问题。
- **GitHub Release 403 限频无感降级与更新稳定性**：
  - 接入官方 Web Atom Feed 动态解析兜底机制，遇到 GitHub API 403 Rate Limit 时自动无缝降级至 `releases.atom` 获取版本更新；
  - 支持附带 `GITHUB_TOKEN` 鉴权，更新轮询周期优化为 6 小时，彻底根治版本检查失败。
- **编译器与链路稳定性增强**：
  - 在 Sing-box 与 Xray 编译器中透传 `skip-cert-verify` / `allowInsecure` 选项；
  - 自定义覆写声明 proxy-groups 时自动注入候选节点池，修复代理开启后节点测速超时。

---

# 🚀 VPN Parser v1.14.0 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.14.0**！本版带来了重磅新协议扩展、智能内核自适应防护、自定义 User-Agent 以及终端代理深度联动升级：

### ✨ 新特性与核心升级
- **全协议扩展解析与编译导出（TUIC / SSR / WireGuard / Hysteria v1）**：
  - 新增支持 `tuic://`（支持 QUIC UUID、拥塞控制 BBR/CUBIC、ALPN 与 UDP Relay 模式）；
  - 新增支持 `ssr://` / `shadowsocksr://`（完整 Base64 编码解析 host、port、protocol、obfs、password 及 URL 参数）；
  - 新增支持 `wireguard://` 与 `wg://`（解析 private_key、public_key、reserved 预留字段、preshared_key 及多 CIDR 地址）；
  - 新增支持 `hysteria://`（v1 协议与已有 v2 统一解析支持）；
  - 以上所有新增协议均已全链路接入 SQLite 存储、Mihomo / Sing-box 双内核配置生成、以及多格式导出。
- **遇到不支持的协议默认退回 Mihomo（全自动平滑保活）**：
  - 当您在状态栏或偏好中指定了特定代理内核（如 Xray、Shoes 或 Meow），而当前节点采用的协议该内核暂不支持时，系统不再报错中断，而是自动、平滑地回退到全协议工业级成熟的 Mihomo 启动代理；
  - 若在 TUN 模式下选择了不支持 TUN 的内核（如 Xray 或 Shoes），系统同样自动平滑回退至 Mihomo，状态栏透明提示，确保网络永不断连。
- **自定义 User-Agent 支持与防封禁预设**：
  - 新建订阅源弹窗与全局 Ctrl+V / Cmd+V 快速导入支持自定义 `User-Agent`，内置主流客户端预设（`clash.meta`、`clash-verge/v1.7.7`、`sing-box/1.9.0`、`v2rayN/6.42`、`ClashforWindows/0.20.39` 等）；
  - 默认以 `clash.meta` 发起拉取，解决机场面板拦截 403 及非标准协议节点被截断为纯 SS 的问题。
- **Meow 代理超时熔断与 XHTTP/TUN 深度预检**：
  - 深度排查并解决 Meow（`meow-rs`）代理连接全网超时的痛点：针对其不支持 SplitHTTP / xhttp 传输层、Cloudflare ECH 加密握手以及 Windows TUN 环路缺陷，增加启动前智能重定向至 Mihomo；
  - 运行时连通性验证若检测到 Meow 握手超时，自动触发熔断器，无感切换至 Mihomo 瞬间恢复网络。
- **终端代理与 Git 全局代理深度打通**：
  - 开启「终端代理」时，除了写入用户环境变量（大写+小写）外，自动配置 Git 全局代理（`git config --global http.proxy`）；
  - 无论终端是开启代理前还是开启后打开，`git clone` / `git pull` 均可即时生效；
  - 修复 TUN 模式下跳过终端代理的问题，并在仪表盘与设置面板支持即时热开关与退出安全还原。
- **网卡 Fake-IP 残留 DNS（198.18.0.1）自愈清理**：
  - 将 `198.18.0.1` 纳入网卡残留死回环 DNS 监控与网络检测工具箱，彻底消除虚拟网卡残留 DNS 造成的全系统断网。
- **本地 YAML 路径支持与文件导入增强**：
  - 全局 Ctrl+V 直接识别本地路径 YAML，新建订阅源支持本地文件选择器与图标，解决 macOS/Windows 本地配置文件无缝导入。
- **桌面图标尺寸优化**：重新精修并导出多尺寸应用图标（包含 16/24/32/48/64/128/256），视觉更细腻协调。

---

# 🚀 VPN Parser v1.13.1 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.13.1**！本版新增**网络检测与智能修复看板（Network Doctor）**，彻底根除 Meow TUN 模式与进程中断导致的全系统断网，优化跨平台自愈与探测无副作用，并重构侧边栏图标消除日间模式与系统设置撞脸冲突：

### ✨ 新特性与系统网络自愈
- **状态栏新增「网络检测与智能修复（Network Doctor）」看板**：
  - 状态栏底部常驻「网络检测」快速入口，点击唤起全方位网络诊断弹窗；
  - 覆盖**系统网络**（物理网卡死回环 DNS 污染、WinINet 系统代理状态、公网物理直连）、**代理内核**（内核存活状态、Mixed Port 监听、TUN 虚拟网卡就绪状态、后台孤儿僵尸内核扫描）以及**软件环境**（本地控制器 API 鉴权、当前代理节点公网出口连通性）三重维度体检；
  - 纯只读幂等探测，杜绝探测过程中的误杀误操作；支持针对性一键修复与一键全量自愈（自动重置网卡 DNS、重置 WinINet 注册表、清理残留孤儿内核并刷新 DNS 缓存）；
- **根治 Meow TUN 模式与异常退出导致的全系统断网**：
  - 深度对齐 Meow 与 Mihomo 的 TUN 配置面，在开启 TUN 时使用 `auto-route: global` 实现全系统 IPv4（含 IP 直连与 UDP）完整导流，并自动绑定物理网卡防环；
  - 根除原有错误的 20 秒 netsh 阻塞轮询，彻底解决 Meow 启动期间改写 Windows 网卡为 127.0.0.1/::1 后若进程被杀导致全机断网的痛点；
  - 在提权 Supervisor、主程序退出处理、Panic Hook 及启动阶段全面加入物理网卡 DNS 自动检测与自愈清理逻辑；
- **全局 Ctrl+V / Cmd+V 本地路径 YAML 深度支持与 macOS 适配**：
  - 支持直接在全局任意界面按 `Ctrl+V`（macOS 上为 `Cmd+V`）粘贴本地 YAML 文件路径（如 `/Users/.../clash.yaml`、`~/Downloads/clash.yaml`、`D:\configs\clash.yaml`、`file:///...`），自动嗅探并作为本地订阅源接入；
  - 彻底解决 macOS 复制路径（含波浪号 `~`、引号包裹、URL 编码空格 `%20`、`file://` 前缀）无法被识别与读取的痛点；
  - 本地源在文件内容变动时自动重新解析去重与更新节点，不联网也能无缝使用；
- **重构侧边栏与系统设置图标，彻底消除撞脸冲突**：
  - 将「系统设置」升级为精密工业级 6 齿机械齿轮（包含齿形梯形轮廓厚度、中轴承镂空孔与轮毂），彻底告别原先“圆圈+射线”与太阳图标的撞脸混淆；
  - 将「日间模式」重构为饱满发光微晶质感金阳圆盘 + 8 束精短阳光芒线，几何与质感反差鲜明，识别清晰；
- **跨平台适配与测试用例 100% 覆盖**：
  - 网络检测与智能自愈全面适配 Windows 与 Linux（Ubuntu/WSL2），Linux 端自动支持 `ip link` TUN 探测与 `/proc` 归属进程识别；
  - 新增专用单元测试套件，在 Windows 与 WSL2 (Linux) 下全量 445+ 单元测试均 100% 绿色通过。

---

# 🚀 VPN Parser v1.13.0 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.13.0**！本版深度重构并增强了**节点测速管线与批测容错隔离机制**，提供测速任务随时中断控制，彻底移除伪下载测速，并大幅提升 Windows 与跨平台运行稳定性：

### ✨ 新特性与测速管线重构
- **状态栏新增「网络检测与智能修复（Network Doctor）」**：
  - 在状态栏右侧直接提供「网络检测」快速入口，点击即可弹出诊断与修复看板；
  - 覆盖**系统网络**（物理网卡 DNS 回环污染、WinINet 系统代理状态、公网物理直连）、**代理内核**（内核进程存活、Mixed Port 监听、TUN 虚拟网卡就绪状态、后台孤儿僵尸内核扫描）以及**软件环境**（本地控制器 API 鉴权、当前代理节点公网出口连通性）三重维度的全面健康体检；
  - 针对异常项（如 DNS 被污染为 127.0.0.1、系统代理残留死端口、端口冲突等）提供醒目色彩告警，并支持「一键修复全部异常」及单项针对性一键修复，自动重置受损网卡并刷新系统 DNS 缓存；
- **Meow 内核 TUN 模式断网与杀掉后全系统无网根治**：
  - 深度对齐 Meow 与 Mihomo 的 TUN 配置面，在开启 TUN 时使用 `auto-route: global` 实现全系统 IPv4（含 IP 直连与 UDP）完整导流，并自动绑定物理网卡防环；
  - 根除原有错误的 20 秒 netsh 阻塞轮询，彻底解决 Meow 启动期间改写 Windows 网卡为 127.0.0.1/::1 后若进程被杀导致全机断网的痛点；
  - 在提权 Supervisor、主程序退出处理、Panic Hook 及启动阶段全面加入物理网卡 DNS 自动检测与自愈清理逻辑；
- **测速任务随时中断控制（CancellationToken）**：
  - 测速运行期间，状态栏/操作栏的“全部测速”按钮实时切换为高亮醒目的红色“停止测速”按钮；
  - 点击“停止测速”即可在任意阶段（DNS 解析、TCP 预筛选、多内核真实代理握手）安全中断任务并回收子进程资源，杜绝测速卡住无法停止；
- **批次二分隔离回退机制（Binary Split Fallback）**：
  - 为 Sing-box、Xray 与 Shoes 内核全面引入自适应批次二分隔离回退；
  - 批次中任意单一节点配置损坏或解析失败时，系统自动对半拆分二分探测，精准隔离坏节点，彻底杜绝坏节点株连导致整批 64 个正常节点被误判失败；
- **Sing-box WireGuard 批测规则修正**：
  - 解决 `endpoints` 与 `outbounds` 标签不匹配导致的 Sing-box 启动校验失败，确保出站标签在路由规则中严格对应；
- **DNS 投毒与污染容错**：
  - 识别国内常见的 GFW 投毒保留 IP 与 Bogon 假地址，被污染的节点域名在 TCP 预筛选阶段不再被误杀淘汰，自动放行进入内核阶段交由远程 DoH 权威解析救活；
- **修正与默认关闭 `dedup_egress`（同落地物理剪枝）**：
  - 默认关闭物理落地剪枝以确保所有节点均能正常测速；
  - 手动开启时采用 `IP:Port:Protocol:SNI:Path:Credential` 综合特征聚类，彻底消除 Anycast CDN（如 Cloudflare 共享 IP）或中转节点被错误合并误判的隐患；
- **彻底移除裸 HTTP 伪下载测速并精简预筛管线**：
  - 彻底删除了原先通过裸 TCP 向专有代理端口发送明文 `GET /` 的伪测速模块与噪音流量，TCP 预筛专注高效地负责网络连通性与握手延迟初筛；
  - 界面移除误导性的假下载测速选项，避免混淆认知。

### 🛠️ 稳定性与系统级自愈
- **关机与异常退出自愈系统代理（SetConsoleCtrlHandler）**：
  - 注册 Windows 控制台控制处理程序，在接收到系统注销、关机、关闭窗口等事件时，原子化触发直连重置注册表，彻底杜绝异常关机导致下次开机断网；
- **多内核 YAML Override 分流规则转译**：
  - 自定义 YAML 分流规则（Override Rules）全面打通多内核转译适配；
- **WSL2 (Ubuntu Linux) 跨平台测试环境深度兼容**：
  - 优化单元测试端口监听策略，完美适配 WSL2 NAT 模式下的回环网络转发，Linux 与 Windows 全量 439+ 项测试均 100% 绿色通过。

---

# 🚀 VPN Parser v1.12.0 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.12.0**！本版正式集成 **Meow 内核（Mihomo 的 Rust 高性能重写）**，支持 TUN 模式网卡自动化、本地文件订阅源、共享连接池及万级探针性能优化：

### ✨ 新特性与内核集成
- **集成 Meow 内核**：新增集成高性能 Rust 代理内核 Meow（支持 Shadowsocks/VMess/Trojan/VLESS），内存占用仅 ~28MB，速度与稳定性兼备；
- **Meow TUN 虚拟网卡模式**：打通 Meow 的 TUN 模式，提权 runner 自动配置 Wintun 网卡 DNS 指向 `198.18.0.2`（fake-ip 网段），退出时自动还原 DHCP；
- **本地文件订阅源支持**：订阅源支持读取本地文件路径（`file://...` 或普通绝对/相对路径），并在新建源弹窗中明确说明与引导；
- **工作模式动态切换**：在代理运行中点击状态栏「TUN」或「系统代理」开关，自动保存配置并平滑重启代理生效；
- **五内核基准测试**：万级节点并发探针对比测试就绪，覆盖 Mihomo / Sing-box / Xray / Shoes / Meow 五大内核；
- **网络资源优化**：核心轮询与存活检查接入共享 HTTP Client 连接池，避免频繁创建连接导致系统句柄耗尽。

### 🛠️ 体验与稳定性优化
- **内核选择下拉菜单优化**：放宽下拉宽度并将高度上限提升至 330px，完整展示 6 个内核选项，避免“自动选择”被卷出可视区；
- **WebRTC 防护与工作模式状态联动**：修复 TUN 模式下状态联动展示。

---

# 🚀 VPN Parser v1.11.1 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.11.1**！本版修复部分订阅在 Shoes 内核下无法启动的问题：

### 🛠️ 缺陷修复
- **Shoes 因 `GEOIP,LAN` 类别不存在而拒启**（`DAT category "LAN" not found`）：
  - 订阅里常见的 `GEOIP,LAN,DIRECT` / `GEOSITE,LAN,DIRECT` 写法，在 Loyalsoldier geo 库里
    对应类别叫 `private`，直传会让 Shoes 拒绝整个配置、代理起不来；
  - 现在编译配置时自动映射 `LAN → private`（mihomo / Shoes 两个编译器都接入），语义不变；
  - 新增类别存在性防护：编译前直扫 dat 库（大小写不敏感，与内核判定一致），
    库里确实没有的类别对应规则自动丢弃——该规则本来也匹配不上，不再拖垮整个代理；
  - geo 分流库的就绪检查从"仅 Mihomo"扩展到全部内核，Shoes 首次启动也会自动补库。
- **连接表规则徽标修正**：Shoes 返回的标量规则带 JSON 引号（如 `"0.0.0.0/0"`），
  兜底规则此前显示成 `IP-CIDR("0.0.0.0/0")`，已正确显示为 `MATCH`。

---

# 🚀 VPN Parser v1.11.0 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.11.0**！本版正式集成 **Shoes 多协议代理内核**（仪表盘可直接切换），并修复其分流规则编译中的严重缺陷：

### ✨ 新功能
- **运行内核下拉选择**：仪表盘状态卡"协议"右侧新增内核选择器（自动选择 / Mihomo / Shoes / Sing-box / Xray），支持运行中热切换并持久化保存；
- **Shoes 内核完整集成**：订阅节点编译为 Shoes 配置（VLESS/VMess/Trojan/Shadowsocks/AnyTLS/Reality），支持下载更新、批量测速与 Clash API 流量统计。

### 🛠️ 关键缺陷修复
- **Shoes 误拦全部 HTTPS（ERR_EMPTY_RESPONSE 根因）**：
  - QUIC 拦截规则此前被译成裸 `destination_port: 443`，而 Shoes 规则无 TCP/UDP 维度，导致所有未命中前置域名规则的普通 HTTPS 网站被静默拦截；现按语义整体跳过；
  - 多谓词规则（如 STUN 端口列表 + 端口段）拆分为多条平铺规则，规避 Shoes `any: + no_resolve` 组合缺陷；
  - VLESS Reality 节点识别增强：兼容 `reality-opts` 内嵌公钥写法与空 `pbk` 字段（不再把普通 TLS 误判为 Reality）；
  - WebSocket + TLS 节点自动兜底 `alpn_protocols: ["http/1.1"]`，规避 CDN 边缘 HTTP/2 协商破坏 WS 握手；
  - 局域网直连规则补齐 `no_resolve`，防止境内 DNS 污染抢先解析境外域名。
- **策略组切换防护**：Shoes 仅暴露 PROXY 主策略组，切换其它子组前先校验组是否真实存在，不再触发内核 404 报错；启动代理后的待应用调度选择延迟到内核上报组列表后再执行。

### 🎨 界面优化
- **连接分流规则徽标归一化**：Shoes 返回的原始规则 JSON（`local-mixed (root): {...}`）提炼为与 Mihomo 一致的标准徽标（`GEOSITE(cn)`、`DOMAIN-SUFFIX(...)`、`MATCH` 等），目标列直接显示 `PROXY` / `DIRECT`；
- **节点质量分档校准**：质度徽标与延迟着色按隧道实测场景放宽为 优≤300ms / 良≤800ms / 差>800ms，全库延迟频谱条同步调整为 200/500/1000 分档，不再把可用节点一律判成"质度差"。

---

# 🚀 VPN Parser v1.10.1 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.10.1**！本版主要修复 TUN 模式启动体验与仪表盘状态卡出口归属检测的稳定性：

### 🛠️ 缺陷修复与体验优化
- **TUN 模式启动体验修复**：
  - 修复代理启动及 TUN 提权启动瞬间会错误弹出“IP 检测”对话框的问题；
  - 移除状态切换过程中的非必要弹窗调用，保证无感纯净启动。
- **仪表盘出口画像（机房/住宅）稳定性增强**：
  - 接入 `egress_risk_view` 综合画像视图，支持“检测中”过渡状态以及服务器节点归属兜底呈现；
  - 出口 IP 探测在代理刚启动建联瞬间若遇内核尚未完成 outbound 握手，增加 1.5 秒自动重试，确保“机房/住宅”与落地组织信息稳定呈现。

---

# 🚀 VPN Parser v1.10.0 发布说明 / Release Notes

🎉 欢迎使用 **VPN Parser v1.10.0**！这一版带来全新的 **Apple 雅致风格仪表盘 (Dashboard v4)**、**策略组调度抽屉**、**系统代理与 TUN 模式双开**，以及 **Windows 便携版免安装打包**。

---

## 🌟 本版核心更新

### 🖥️ 1. 全新仪表盘 v4 (Apple 雅致设计语言)
- **视觉风格升级**：对齐 Apple macOS 设计规范，采用 14px 优雅圆角卡片、极细微边框 `#E3E6EB`、低饱和柔和底衬与层次分明的大字排版。
- **现代化布局**：
  - **第 1 行（核心态势）**：状态大卡（带拟物启停大圆按钮、动态运行时长、出口 ASN/ISP 归属、协议胶囊、真实机房/住宅质量检测、IPv4/IPv6 探测）与上传/下载速率卡（实时流速、峰值监控、累计流量与平滑折线波形）。
  - **第 2 行（服务与策略）**：
    - **服务连通性**：真实并行异步探测 Google、ChatGPT、GitHub、YouTube 连通状态与延迟，带服务专属图标，点击可直接打开对应网站；
    - **分流规则**：实时呈现广告拦截、国内直连、流媒体解锁与兜底规则的命中统计；
    - **出站模式**：规则模式、全局代理、直接连接三段式胶囊切换；
    - **策略组**：展示核心策略组当前激活节点及其延迟。
  - **第 3 行（底部控制台）**：终端代理（支持一键复制命令）、端口代理（混合端口）、局域网代理（自动探测并展示本机真实局域网 IP）、系统代理、TUN 模式五卡水平对齐控制。

### 🗂️ 2. 策略组调度抽屉 (Policy Group Drawer)
- 点击策略组卡片即刻滑出占半屏宽度的调度抽屉，支持 4 种调度方式切换：**延迟选优**、**故障转移**、**负载均衡**、**手动指定**。
- 手动指定模式直接调用完整可用节点池，支持双列瀑布流、国旗代码徽标、国家/地区快捷筛选与关键词检索。
- 支持在代理未启动状态下预选目标节点，启动时直接以该节点生效。

### ⚡ 3. 系统代理 + TUN 模式双开
- 支持系统代理 (L7) 与 TUN 模式 (L3) 同时启用，两者具备独立开关状态。
- Windows 下双开模式自动接入管理员权限 UAC 提权流程，确保驱动与网络接管平滑执行。

### 📊 4. 恢复独立「活跃连接」审计标签页
- 独立展示「连接列表 / 进程带宽 / DNS 记录」三项详细表格，优化过滤与搜索体验，去除冗余操作列。

### 🔍 5. 默认显示与界面优化
- 界面默认字体缩放调整为 **120%**，文字清晰易读。
- 窗口默认尺寸规范为 **1280 × 800**（中屏），精简冗余尺寸配置选项。

### 📦 6. GitHub Actions 增加 Windows 便携版打包
- 持续集成发布脚本整合为 `windows.yml`。
- 发布时自动打包输出 `vpn-parser-v1.10.0-windows-x64-portable.zip` 免安装便携版，配合安装包双通道分发。

---

## 📐 验证与测试

- **测试用例**：全量单元测试 **418 passed / 0 failed**（9 ignored）。
- **打包验证**：安装包（Inno Setup）与便携版 ZIP 压缩流程均通过校验，生成完整 SHA-256 校验清单。

---

## ⬇️ 获取与升级

- **安装版**：下载 `vpn-parser-1.10.0-windows-x64-setup.exe` 运行安装。
- **便携版**：下载 `vpn-parser-1.10.0-windows-x64-portable.zip` 解压后直接运行 `vpn-parser.exe`。
- **在线更新**：已安装 v1.3.0+ 的用户可在「关于 → 检查更新」中一键检测并升级。
