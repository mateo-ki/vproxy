# VProxy

<p align="center">
  <b>简体中文</b> | <a href="README.en.md">English</a>
</p>

Rust + egui 编写的高性能现代化跨平台代理工作站：采集订阅、解析节点、驱动五大代理内核（Mihomo / sing-box / VP-Core / Xray / Meow），并实测代理可用性与延迟。

<p align="center">
  <img src="docs/images/dashboard.png" alt="VProxy 控制台主界面" width="100%">
</p>

- **Windows**：安装包（Inno Setup）+ 便携版（Scoop 一键安装）+ 系统代理一键控制 + TUN 虚拟网卡模式（带管理员提权）
- **Linux**：通用免安装 **AppImage**、Debian/Ubuntu **deb** 与 Fedora/RHEL **rpm** 全套发布包支持，提供本地混合代理端口（默认 `127.0.0.1:9980`）
- **OpenWrt**：提供原生 **.ipk** 服务包（x86_64 / aarch64_generic）与通用 **LuCI Web 控制面板 (`luci-app-vproxy`)**，集成 `procd` 守护与 UCI 配置，超轻量无头微服务常驻路由器（~20MB 内存），详见 [OpenWrt 部署指南](docs/openwrt.md)
- **macOS**：原生 DMG 拖拽安装包与便携归档（Apple Silicon 与 Intel 架构支持）；Mihomo TUN 通过独立后台服务授权，节点与 TUN 仍由界面控制，详见 [macOS TUN](docs/macos-tun.md)

## 功能

**采集**
- 订阅 URL（支持 `YYYY-MM-DD` 日期占位符）
- Gist 搜索页发现：把 gist raw 直接登记成订阅源
- Telegram 频道：读 `t.me/s/<频道>` 网页预览，裸节点链接和订阅链接都取，节点只增不删
- 原生 `warp://native` 采集源：直接调用 Cloudflare WARP 设备注册接口生成 MASQUE 节点

**测速与健康**
- 先 TCP 预筛，再经内核（支持 Mihomo 并发控制口与 VP-Core 原生高并发测速）真实访问测试 URL 计延迟，可选单节点真实下载/上传 3.6 秒吞吐实测（绝不合成估算指标），**开启链式代理时测速同步经前置中继节点出站**；启动及运行探活支持多测试地址依次回退
- 出口健康条按最近 24 小时实测画，不看进程状态挂绿勾；IP 风险与归属地检测采用弹窗独立状态隔离，自动区分 CDN 前端（Anycast 优选 IP）与代理真实出口国家，探测任意节点绝不切换当前运行节点或污染首页出口显示
- 出口切换记录落库留 90 天，按本地日分组，含"该切但没找到替补"

**选路**
- 内核层：`PROXY(select) → 自动选择(url-test) → 漏网之鱼`，换节点不重读配置，支持活动节点与内核实际出口双向同步（防止手动切组或轮询漂移）；已选/运行节点完整快照落库防误删，订阅刷新缺失或单次测速/清理不会丢失当前节点
- 应用层：故障转移调度器（EWMA + 断路器 + 滞后 + 最小切换间隔）
- 替补池空了可自动补一轮低并发全量测速（默认关）

**分流规则**
- GEOSITE / GEOIP / 域名 / 端口 / 进程名等匹配器，规则可增删改；支持默认纯 IP DoH 与 `sniffer.skip-domain` 防误嗅探
- **规则命中页**支持分组筛选、关键词检索、本轮目标合并计数展开明细；DNS 记录页支持分流分组统计过滤
- 单屏四步「路由与 DNS 链路追踪」（支持控制台测速图标左侧快捷直达）：展示入站 → DNS 安全判定 → 命中规则 → 出口节点，集成前置 IP 规则触发解析与明文泄露风险提示
- **快捷加规则与热重载**：在连接/审计列表直接加规则自动同步规则文本并热重载内核；GeoIP/GeoSite 采用多镜像阶梯对冲、启动限时快抢与代理就绪后后台补全热重载（新机弱网下 VP-Core 亦可秒级拉起）
- 导入 / 导出：吃 mihomo 规则文本、JSON 数组、Clash Verge 扩展脚本，解析后先给预览再落库

**代理与内核**
- 系统代理（默认开启防覆盖守护、关闭不强抢、死快照自指过滤、macOS `networksetup` 权限不足时单次 `osascript` 提权与安全回滚、控制器端口冲突自动改绑空闲端口）、TUN（提权交接单实例、可选严格物理网卡 DNS 守卫），以及终端 `HTTP_PROXY` 控制
- 网络设置支持统一配置 **排除列表 / 绕过地址 (Bypass)**（如 `192.168.0.0/16`、`*.local`），联动系统代理绕过、TUN `route-exclude-address` 与内核直连规则；日志抽屉支持应用 `tracing` 日志与内核输出秒级实时同步
- 网络体检内置 DNS 防泄露静态审计、物理网卡 IPv6 RA/RDNSS 旁路泄露检查与 Windows 智能多宿主解析一键修复（`DisableSmartNameResolution=1`）
- 内核缺失或切换回退时开下载/「历史版本」弹窗：支持 ghfast / gh-proxy / 官方直连 / 走代理 / 本地导入，按 GitHub Releases + SHA-256 校验安全下载替换（安装包默认不含内核、轻量分发）
- 按 exe 路径加防火墙允许规则；单实例互斥；托盘

**软件自身**
- 关于页在线更新（正式版检查与历史版本独立回退下载）、一键复制环境信息、默认收起的本机目录快捷复制/打开
- 极简分组卡片式「系统设置」（内置隐私安全与插件商店）、控制台底部五卡与上方双列网格严密对齐（含端口映射独立抽屉与左下角上拉出站模式切换）、流量统计支持进程级 socket 回溯识别、多语言界面、5 套配色主题、Ctrl+K 命令面板、85%~140% 整页缩放
- 本地 HTTP API（默认 `127.0.0.1:8080`，强制 bearer 鉴权，并兼容 Clash RESTful `/proxies`、`/proxies/{name}/delay` 与批量 `POST /proxies/delay` 探针接口）
- 导出 mihomo / sing-box / xray 配置与 VP-Core 原生 DSL 配置

## 协议

**解析**（分享链接 / 订阅 / Clash YAML / Base64 / 混合文本）：
`ss` `ssr` `vmess` `vless` `trojan` `hysteria` `hysteria2/hy2` `tuic` `wireguard/wg/awg` `socks5` `http(s)` `masque` `snell` `naive(+https/+quic)` `mieru` `ssh` `tailscale` `juicity` `shadowtls` `openvpn`

**连接**（按节点自动选择内核，见 [架构与内核选路](docs/architecture.md)）：

| 内核 | 可运行协议 |
| :--- | :--- |
| VP-Core（原生内核） | `ss` `ssr` `vmess` `vless` `trojan` `snell` `hysteria2` `tuic` `juicity` `anytls` `mieru` `naive` `ssh` `brook` `wireguard` `masque` `openvpn` `http(s)` `socks5` |
| Mihomo | `ss` `ssr` `vmess` `vless` `trojan` `hysteria` `hysteria2` `tuic` `anytls` `snell` `mieru` `openvpn` `wireguard` `masque` `http(s)` `socks5` |
| sing-box | `ss` `vmess` `vless` `trojan` `hysteria2` `tuic` `anytls` `ssh` `wireguard` `http(s)` `socks5` |
| Xray | `ss` `vmess` `vless` `trojan` `http(s)` `socks5` |
| Meow | `ss` `vmess` `vless` `trojan` `hysteria2` `snell` `anytls` `http(s)` `socks5` |

选路要点：`snell` 优先 Mihomo，`ssh` 优先 sing-box，`naive` 与 `juicity` 专属 VP-Core（mihomo 不支持、sing-box 1.12 起移除），`openvpn` 优先 VP-Core 原生出站（VPN Gate 实测、mihomo 兜底）；`xhttp/splithttp` 传输层仅 VP-Core 支持，命中时自动改由 VP-Core 运行。解析到但当前装不到内核的协议会在界面标注，不会静默丢弃。

## 文档

- [架构与内核选路](docs/architecture.md) — 模块划分、协议 × 内核矩阵、内核偏好与回退规则（当前现状的唯一事实源）
- [OpenWrt 部署指南](docs/openwrt.md) · [macOS TUN 指南](docs/macos-tun.md)
- [发布说明](RELEASE_NOTES.md) — 每个版本的功能与修复
- 历史设计文档（仅作决策记录，不再反映现状）：[design.md](design.md) · [requirements.md](requirements.md) · [tasks.md](tasks.md)

## 运行与打包

### 直接运行与编译
```bash
cargo run --release                 # 直接跑
cargo build --release               # 编译 release 二进制
```

### Windows 安装 (Scoop 一键安装)
```powershell
# 无需添加 bucket，直接通过 GitHub Raw 安装并自动配置便携数据持久化
scoop install https://raw.githubusercontent.com/mateo-ki/vproxy/main/vproxy.json

# 后续升级
scoop update vproxy
```

### Windows 安装包 (Inno Setup)
```powershell
# 编译 Inno Setup 安装向导，产物输出至 dist/
"<Inno Setup>\ISCC.exe" installer/vproxy.iss
```

### Linux 全套发行包 (AppImage / deb / rpm)
```bash
# 在 Linux / WSL 环境下一键生成全套 Linux 发布包并归档至 dist/
bash scripts/build_linux_packages.sh

# 或在 Windows 下调用 PowerShell 包装脚本自动化构建
powershell scripts/build_linux_packages.ps1
```

### OpenWrt 原生安装包 (.ipk)
```bash
# 交叉编译无头静态版本（以 x86_64 或 aarch64_generic 为例）
cross build --release --no-default-features --target x86_64-unknown-linux-musl

# 使用轻量级打包脚本生成 OpenWrt .ipk
./packaging/openwrt/make_ipk.sh target/x86_64-unknown-linux-musl/release/vproxy x86_64 dist
```

数据都在程序目录的 `data/` 下：主库 `vproxy.db`（订阅源、设置、遥测），节点按源分片存 `data/subscriptions/*.db`。

## OpenWrt 部署与微服务联动

VProxy 原生支持 OpenWrt 路由器环境（X86 软路由及 ARM64 路由器），作为轻量级本地微服务运行（常驻私有工作集内存仅约 20MB ~ 30MB），自动为 **OpenClash**、**PassWall**、**SSR-Plus** 等插件提供纯净、低延迟、自动保活的优质节点池。

- **快速安装**：下载对应架构的 `.ipk` 与通用 LuCI 插件包，在路由器中执行 `opkg install ./vproxy_*.ipk ./luci-app-vproxy_*.ipk`；
- **原生 LuCI 管理面板**：安装后在路由器后台「服务」➔「VProxy」即可进行节点池监控、真握手测速、订阅增删与参数调优；
- **配置与自启**：配置文件为 `/etc/config/vproxy`，由 `procd` 守护（`/etc/init.d/vproxy`）支持异常崩溃 5 秒自愈复活；
- **插件联动**：在 OpenClash 订阅地址填入 `http://127.0.0.1:8080/api/export/clash?quality_only=true&limit=60`，即可自动拉取最高质量的实测可用节点；
- **完整使用指南**：详见 [OpenWrt 部署与微服务联动指南](docs/openwrt.md)。

## 上手

1. 订阅源页加一条源（或跑一次 Gist / Telegram 发现），点拉取
2. 节点池点一个节点作为出口 → 启动代理（没装内核会自动开下载窗口）
3. 浏览器打不开境外时，先看表头那行实测健康，而不是看它有没有绿

## 已知边界

- Windows TUN 提权执行用户目录内的内核；macOS Mihomo TUN 在管理员授权后安装并运行受保护的内核副本，其他 macOS 内核的 TUN 暂不支持
- url-test 只看"到测试 URL 的 HTTP 延迟"，不看带宽也不看落地 IP 信誉
- 免费共享订阅失效极快，测通数量长期偏低是常态

## 免责声明

1. **用途限制与合规性**：本项目是一个基于 MIT 许可证开源的客户端网络调试与代理管理技术工具，仅供计算机网络原理学习、网络协议分析及科研教学使用。使用者在使用本项目时，必须严格遵守所在国家与地区的法律法规，严禁将本项目用于任何违反法律、行政法规或危害网络安全的行为。因违反法律法规使用本项目所产生的一切直接或间接法律责任及后果，均由使用者自行承担，本项目作者、贡献者及分发者概不承担任何连带责任。
2. **服务免责**：本项目自身不提供、不分发、不托管、亦不转售任何代理节点、网络线路、VPN 专线或跨境数据加速服务。软件内展示或使用到的所有节点、订阅链接及网络规则，均由使用者本人自行收集、添加及配置。
3. **零遥测与数据隐私安全**：本项目严格贯彻无遥测原则，代码中不包含任何后台统计、埋点追踪或数据收集上报模块。用户配置、订阅源地址、节点数据库、分流规则以及测速与切换记录均仅保存在用户本地设备的数据目录（`data/`）中，数据绝不上传云端，且卸载程序不会强制删除本地个人配置与数据库。
4. **联网动作透明度**：本软件在默认常规运行中的网络请求仅限于主动发起的“数据取回”：包括拉取用户添加的订阅源内容、检测本地公网出口 IP、向官方仓库检查并下载软件更新、下载开源代理内核与 GeoIP/GeoSite 规则库，以及进行分流可用性探测时的公共 DNS 域名解析。
5. **用户主动触发的外发行为**：除上述常规取回外，仅在以下两处需要用户明确主动配置或手动点击时，才会产生单次网络请求：① 用户主动配置并点击将测通节点发布至自建 Web 后台；② 用户主动点击发起 IP 风险与归属地画像检测（请求第三方权威接口 ipinfo.io、ip-api.com、ipwho.is 查询该 IP）。
6. **第三方内核与规则免责**：本项目调用的代理内核（VP-Core、Mihomo、sing-box、Xray、Meow 等）与 Geo 规则数据库均为独立分发的开源项目，按各自开源许可证独立维护，其功能、安全性与网络稳定性完全由对应上游项目负责。软件界面所呈现的延迟、吞吐速率及健康度均为用户本机运行时的瞬时探测采样值，不构成对任何节点长期可用性、连接质量或稳定性的保证。

## 社区

本开源项目已链接并认可 [LINUX DO 社区](https://linux.do)。

## 许可证

MIT License，条款见 [LICENSE](LICENSE)。第三方内核（mihomo / sing-box / xray）与 Geo 规则库按各自的许可证分发，本仓库只调用其可执行文件、不重新授权它们。
