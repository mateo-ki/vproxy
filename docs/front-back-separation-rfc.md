# 托盘真释放渲染上下文与前后台分离架构评估

> 本文基于 VProxy v1.17.9 在 Windows 10/11 下的真实实测数据与当前源码边界编写，用于评估**托盘常驻零渲染内存**与**前后台分离（Daemon-First）**演进路径。

---

## 1. 背景与本机实测基线

此前测试（包括 Win10 企业版 LTSC 21H2 反馈）暴露出一个典型差异：VProxy 的 **Working Set（工作集）显著低于 Electron/WebView2 客户端**，但 **Private Memory（私有提交内存）仍偏高**。在本机对 `target/release/vproxy.exe` 做分项实测得到如下拆解：

| 运行形态 | 进程 | WS（工作集） | Private（私有提交） | 实测观察结论 |
| :--- | :--- | ---: | ---: | :--- |
| **`--headless` 无头服务** | `vproxy` | **1.4 MB** | **23.7 MB** | Rust 核心 + Tokio + SQLite + HTTP API |
| **空 GUI 窗口（0 节点、未开内核）** | `vproxy` | **15.9 MB** | **165.9 MB** | 仅初始化 GUI 渲染窗口即新增 **+142.2 MB Private** |
| **完整桌面端（已加载全量节点缓存）** | `vproxy` | **31.3 MB** | **359.1 MB** | 含旧节点摘要缓存 + UI 状态 |
| **运行中的代理内核** | `vpcore` | **24.0 MB** | **198.7 MB** | 代理运行时 + Geo 规则数据库 |

其中，空 GUI 窗口加载的核心图形驱动模块（实测 `Get-Process -Module`）：
`dxgi.dll`, `opengl32.dll`, `igxelpgicd64.dll`, `d3d12.dll`, `igdml64.dll`, `igdgmm2_64.dll`, `igdgmm64.dll`, `igdgmmstaging_64.dll`, `igc64.dll`, `igc-default64.dll`

以及 GUI 层常驻对象：
- 整包加载的系统中文字体（`src/gui/fonts.rs` 读取 `msyh.ttc` 原始字节 + `epaint` 字形图集）；
- 过去节点列表读取时将全库节点塞入 `Database::node_summaries_cache` 及全量 `VpnApp::proxy_nodes`（现已改为跨分库真 SQL 分页 + `proxy_nodes` 200 条封顶 + 托盘清理）。

---

## 2. 为什么单进程 `eframe` 无法“假释放渲染上下文”？

1. **`winit` 单进程 `EventLoop` 限制**：在当前 `eframe 0.36.2` / `winit` 架构下，同一操作系统进程生命周期内只允许创建并运行一次 `EventLoop`；退出 `eframe::run_native` 后无法在同进程内再次拉起新窗口。
2. **显卡驱动 Commit 不随最小化/移出屏幕释放**：`SetProcessWorkingSetSize` 仅把页面从物理工作集移出（把 WS 压到 15~30 MB），但 OpenGL ICD / D3D12 驱动缓冲与着色器编译器（`igc64.dll` / `nvoglv64.dll`）一旦映射进进程，**不退出 GUI 进程就不会释放 Private Commit（~142 MB+）**。
3. **`Visible(false)` 陷阱**：Windows 下隐藏 `eframe` 窗口会导致收不到 `WM_PAINT`，使 `ControlFlow::Poll` 退化成 100% 空转烧 CPU，这也是现行方案使用屏幕外停放（`park_to_tray()` 移至 `-32000, -32000`）的原因。

结论：**要让托盘常驻真正释放那 ~142 MB+ GPU/字体私有内存，唯一的工程解是“GUI 进程可销毁，核心与托盘常驻在无头后台进程”——即前后台分离。**

---

## 3. 架构演进方案对比

| 维度 | 方案 A：现行单进程优化（已落地） | 方案 B：无头守护临时交接（不推荐） | 方案 C：Daemon-First 前后台分离（推荐终态） |
| :--- | :--- | :--- | :--- |
| **实现原理** | 单进程 + 真 SQL 分页 + `proxy_nodes` 上限 + 停放托盘时清空 UI 列表/DB 缓存 + `mi_collect(true)` | 关窗退 GUI 前临时拉 `--headless --tray` 重启内核接管，唤醒时再杀后台重启内核 | 后台 `vproxy --daemon` 常驻（无 `eframe`、无 GPU、带 Win32 托盘），GUI 按需启停并通过 HTTP/SSE 通信 |
| **托盘常驻 Private** | `~170–220 MB`（仍含 ~142 MB GPU 上下文） | `~25–35 MB` | **`~25–35 MB`**（彻底消除 GPU/字体占用） |
| **开关窗口代理连通性** | **0 断流** | 每次收放托盘会 **重启内核（断流 0.3~2s）** | **0 断流** |
| **TUN / UAC 兼容** | 整进程提权交接 | 每次切换极易触发 UAC 与端口争抢 | 后台守护一次提权 / Helper 服务常驻，GUI 永远普通权限 |
| **改动规模与风险** | 小（已完成，零功能回退） | 中（状态同步竞态多，易掉线） | 大（需要把 UI 直接操作改为 API 调用） |

---

## 4. 前后台分离（方案 C）现有基础与接口盘点

### 已有可直接复用的底座（无需重造）
1. **无头核心与 HTTP 服务**：`src/main.rs --headless` 与 `src/api/mod.rs` 已跑通核心链路（实测仅 `1.4 MB WS / 23.7 MB Private`）；
2. **多实例互不误杀安全守卫**：已在 `src/platform/mod.rs` 与 `src/main.rs` 补充父进程存活校验（`alive_vproxy_pids`）与 `--headless` 跳过逻辑，杜绝兄弟进程互相杀死代理内核；
3. **已有 REST API 覆盖**：
   - 代理：`GET /api/proxy/status`、`GET/PUT /api/proxy/config`、`POST /api/proxy/{start,stop,restart}`、`GET /api/proxy/log`
   - 节点/源：`GET /api/nodes`、`GET/POST /api/sources`、`POST /api/sources/{id}/fetch`、`POST /api/nodes/speedtest`
   - 设置/内核/导出：`GET/PUT /api/settings`、`GET /api/kernels`、`POST /api/kernels/update`、`GET /api/export/*`

### 待补齐的核心缺口（与 `VpnApp` 解耦项）
目前 `src/gui/` 仍有约 **4 类功能**直接操作进程内对象（`self.db` / `self.proxy_manager` / `self.speedtester` / `self.router`），拆成纯前端需要补以下 API：
1. **实时观测与推送流**：`GET /api/events`（SSE，替代内存 `mpsc::Sender<BgMsg>` 推送测速进度、日志增量、状态变化、失败提示）与 `GET /api/connections` / `GET /api/rules/hits` / `GET /api/traffic/ranking`；
2. **故障转移与链路诊断**：将 `src/gui/failover.rs` 的自动故障切换判定下沉至后台守护任务（否则 GUI 关掉后后台就失去了自动故障转移与 24h 健康记录采样）；
3. **桌面专属能力边界**：路由链路追踪、IP 风险弹窗、网络体检与修复（`network_doctor`）、系统代理漂移守护统一由后台服务执行，GUI 只发送指令；
4. **Win32 原生托盘迁移**：把 `src/platform/mod.rs` 的原生托盘从 `VpnApp` 迁到后台守护线程（零 `egui`/`eframe` 依赖）。

---

## 5. 建议的分期实施路线图

- **Phase 1（已完成）**：
  - 跨分库真 SQL 分页（彻底摘除 `list_nodes` / `list_filtered_node_ids` 对 `node_summaries_cache` 的全量常驻）；
  - GUI `proxy_nodes` 封顶 200 条、收进托盘释放 UI 列表与 DB 缓存 + `mi_collect(true)`；
  - 修复多实例孤儿内核清理误杀父进程仍存活的代理内核。
- **Phase 2（下沉后台状态机，零界面改版成本）**：
  - 把 `failover` 健康探活 & 自动切换、24h 出口健康采样、系统代理漂移守护从 `VpnApp::tick_logic` 移入 `ProxyManager` / 后台调度任务，使 `--headless` 模式具备与桌面端一致的自治能力；
  - 在 `src/api/mod.rs` 补齐 `GET /api/events`（SSE）、`/api/traffic/*`、`/api/diagnostics/*`。
- **Phase 3（Daemon + On-Demand GUI 上线）**：
  - 后台 `vproxy --daemon` 常驻（托管原生托盘 + `ProxyManager` + `HTTP/NamedPipe`）；
  - 默认启动唤醒/拉起 `vproxy-gui`，关闭到托盘直接退出 GUI 进程，释放全部 ~142 MB+ GPU/字体私有提交。
