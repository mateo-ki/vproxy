# VProxy

<p align="center">
  <b>简体中文</b> | <a href="README.en.md">English</a>
</p>

基于 **Rust + egui** 构建的跨平台代理工作站：采集订阅、解析节点、驱动五大内核（VP-Core / Mihomo / sing-box / Xray / Meow），并持续实测节点可用性与延迟。

<p align="center">
  <img src="docs/images/dashboard.png" alt="VProxy 控制台主界面" width="100%">
</p>

## 平台支持

| 平台 | 分发形式 | 网络接管能力 | 说明 |
| :--- | :--- | :--- | :--- |
| **Windows** | Inno Setup 安装包 / Scoop 便携版 | 系统代理、终端代理、TUN（管理员提权） | 支持开机自启、防火墙放行 |
| **macOS** | DMG（Apple Silicon / Intel） | 系统代理、Mihomo TUN（独立后台授权） | 详见 [macOS TUN 指南](docs/macos-tun.md) |
| **Linux** | AppImage / `.deb` / `.rpm` | 本地混合端口（默认 `127.0.0.1:9980`）、终端代理 | 支持常见发行版 |
| **OpenWrt** | `.ipk` + `luci-app-vproxy` | 无头轻量微服务（~20MB 内存，`procd` 守护） | 详见 [OpenWrt 部署指南](docs/openwrt.md) |

## 核心特性

- **多源采集与解析**：支持标准订阅 URL（含日期模板）、Gist 发现、Telegram 频道预览抓取、原生 WARP 设备注册，覆盖 Share URI / Clash YAML / Base64 等混合文本，并内置真实 SQL 跨分库分页与订阅删除同步清理。
- **真实测速与链路追踪**：TCP 预筛 + 内核并发实测真实 URL 延迟与 3.6s 下载/上传吞吐（支持链式代理同步测速与 AnyTLS 深度兼容）；内置独立 IP 归属与风控探测，以及入站 → DNS → 规则 → 出站四步链路追踪。
- **分流规则与审计**：内置 GEOSITE / GEOIP / 域名 / 端口 / 进程规则与表格编辑，支持在连接审计与未匹配列表直接一键补规则并热重载内核；提供网络防泄露体检与绕过列表（Bypass）。
- **多内核选路与故障转移**：按协议自动匹配最优内核并支持单向/双向组同步，内置 EWMA + 断路器故障自动切换；首次使用或缺失内核时自动弹窗按 SHA-256 校验安全下载（安装包默认不内置大体积内核）。
- **统一配置与存储优化**：支持 `data/vproxy.yaml` 统一配置热重载（局部/全量补丁、HTTP `/api/config-file` 与 GUI 双向同步）、托盘常驻自动释放 UI/SQLite/`mimalloc` 内存及一键「存储清理」（安全跳过活跃代理工作目录）。
- **HTTP API 与无头服务**：提供带 Bearer 鉴权的本地管理与 Clash 兼容 API（默认 `127.0.0.1:8080`），可导出 Mihomo / sing-box / Xray / VP-Core 配置，或作为 OpenWrt 上游节点过滤服务。

## 协议支持

**支持解析**：`ss` `ssr` `vmess` `vless` `trojan` `anytls` `hysteria` `hysteria2/hy2` `tuic` `wireguard/wg/awg` `socks5` `http(s)` `masque` `snell` `naive(+https/+quic)` `mieru` `ssh` `tailscale` `juicity` `shadowtls` `openvpn`

**内核连接矩阵**（自动按协议选路与回退，详见 [架构与内核选路](docs/architecture.md)）：

| 内核 | 支持出站协议 |
| :--- | :--- |
| **VP-Core**（原生） | `ss` `ssr` `vmess` `vless` `trojan` `snell` `hysteria2` `tuic` `juicity` `anytls` `mieru` `naive` `ssh` `brook` `wireguard` `masque` `openvpn` `http(s)` `socks5` |
| **Mihomo** | `ss` `ssr` `vmess` `vless` `trojan` `hysteria` `hysteria2` `tuic` `anytls` `snell` `mieru` `openvpn` `wireguard` `masque` `http(s)` `socks5` |
| **sing-box** | `ss` `vmess` `vless` `trojan` `hysteria2` `tuic` `anytls` `ssh` `wireguard` `http(s)` `socks5` |
| **Xray** | `ss` `vmess` `vless` `trojan` `http(s)` `socks5` |
| **Meow** | `ss` `vmess` `vless` `trojan` `hysteria2` `snell` `anytls` `http(s)` `socks5` |

## 安装与构建

### 快速安装（Windows Scoop）

```powershell
scoop install https://raw.githubusercontent.com/mateo-ki/vproxy/main/vproxy.json
scoop update vproxy
```

### 源码运行与打包

```bash
cargo run --release                              # 本地运行 GUI
cargo build --release                            # 编译桌面 release
cargo check --no-default-features                # 检查无头（CLI / API）构建
```

- **Windows 安装包**：`<Inno Setup>\ISCC.exe installer/vproxy.iss`（输出至 `dist/`）
- **Linux 发布包**：`powershell scripts/build_linux_packages.ps1`
- **OpenWrt IPK**：`cross build --release --no-default-features --target x86_64-unknown-linux-musl` 后运行 `./packaging/openwrt/make_ipk.sh`

> 运行数据默认保存在 `data/` 目录（主库 `vproxy.db`、统一热重载配置 `vproxy.yaml` 与订阅分片库 `data/subscriptions/*.db`，Linux/macOS 使用系统标准数据目录）。

## 文档

- [架构与内核选路](docs/architecture.md) · [OpenWrt 部署指南](docs/openwrt.md) · [macOS TUN 指南](docs/macos-tun.md) · [发布说明](RELEASE_NOTES.md)

## 免责声明与许可

- 本项目仅作网络协议分析与学习研究工具，**不提供、不托管或分发任何代理节点与网络服务**；使用者需遵守所在国家/地区法律法规。
- 软件严格遵循**零遥测**原则，所有配置、订阅与日志均保存在本地，仅在拉取订阅、检查更新、下载内核/规则及用户主动发起 IP 检测时产生对应网络请求；第三方内核与 Geo 库各自遵循其开源协议。
- 本开源项目基于 [MIT License](LICENSE) 分发，并链接与认可 [LINUX DO 社区](https://linux.do)。
