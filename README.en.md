# VProxy

<p align="center">
  <a href="README.md">简体中文</a> | <b>English</b>
</p>

A high-performance, modern cross-platform proxy workstation built with Rust and egui: collects subscriptions, parses nodes, drives multi-core compilers (Mihomo / sing-box / VP-Core / Xray / Meow), and performs real-world reachability and latency benchmarking.

<p align="center">
  <img src="docs/images/dashboard.png" alt="VProxy Dashboard" width="100%">
</p>

- **Windows**: Modern installer (Inno Setup) + one-click system proxy integration + TUN virtual adapter mode (with elevated privileges)
- **Linux**: Universal **AppImage** (standalone portable bundle), Debian/Ubuntu **deb**, and Fedora/RHEL **rpm** desktop packages, providing local mixed proxy listener (default `127.0.0.1:9980`)
- **OpenWrt**: Native **.ipk** service packages (`x86_64` / `aarch64_generic`) and universal **LuCI Web GUI (`luci-app-vproxy`)**, integrated `procd` supervisor and UCI configuration, ultra-lightweight headless microservice (~20MB memory) for routers, see [OpenWrt Deployment Guide](docs/openwrt.md)
- **macOS**: Native DMG / App packages with Apple Silicon and Intel architecture support. Mihomo TUN uses a privileged background service while the GUI retains node and TUN controls; see [macOS TUN](docs/macos-tun.md).

## Features

### 📡 Subscription & Ingestion
- Standard Subscription URLs (with `YYYY-MM-DD` date placeholder support)
- GitHub Gist automated discovery: directly extracts and registers gists into subscriptions
- Telegram Channels: parses `t.me/s/<channel>` web previews for share links and configurations
- Native `warp://native` source collector for direct Cloudflare WARP MASQUE device registration

### ⚡ Verification & Health
- TCP pre-screening followed by authentic kernel-level HTTP 204 latency benchmarking (supporting Mihomo controller & VP-Core native concurrent probe), with multi-URL fallback probing during startup and health recovery, **routing both batch & single-node speedtests through the configured chain entry relay when chain proxy is enabled**
- Optional single-node real 3.6s download/upload throughput probing (strictly authentic measurements, zero synthetic estimates), plus Anycast-CDN-aware egress IP country calibration (so Cloudflare/preferred-IP nodes resolve to their real exit region)
- 24-hour health timeline graphs based on true connectivity measurements
- Automatic failover history and logging

### 🧠 Smart Policy Routing
- Kernel-layer routing: `PROXY(select) -> Auto(url-test) -> Fallback`, seamlessly switching egress without reloading configurations, with bidirectional sync between UI active node state and live kernel `PROXY` egress
- Persistent active-node snapshot (`selected_node_snapshot`) protecting selected/running nodes across subscription refreshes, failed speedtests, and dead-node cleanups
- Isolated IP risk & geolocation inspection dialog for any node without switching the active running proxy node or overwriting homepage egress status
- External proxy coexistence guard: default system-proxy anti-drift check (5s interval), automatic fallback controller port allocation on conflict, macOS `networksetup` single-prompt privilege escalation when required, and strict `.no_proxy()` isolation for internal direct/control requests
- Global **Bypass / Exclude List** (`192.168.0.0/16`, `*.local`, custom CIDRs/domains) synced across OS system proxy overrides, TUN `route-exclude-address`, and high-priority `DIRECT` kernel rules, alongside 1s live-synced combined application + kernel logs in the Logs drawer
- Application-layer failover scheduler: EWMA smoothed latency + circuit breaker + hysteresis + cooldown intervals
- Built-in smart policy groups: AI service unlocking, US streaming optimization, multi-thread download aggregation, and DIRECT bypass for domestic traffic

### 🌐 Routing Rules & Geo Data
- GEOSITE / GEOIP / Domain / Port / Process matching rules with live hit tracking, policy-group/keyword filters, aggregated per-target expandable connection details, and quick rule creation with hot-reload from live connections
- Pure IP DoH defaults, `sniffer.skip-domain` anti-hijack protection, and built-in DNS leak audit + Windows Smart Multi-Homed Name Resolution & IPv6 RDNSS leak checks in Network Doctor, plus optional TUN Strict DNS Guard
- Single-screen Route & DNS Trace dialog (accessible from the dashboard radar shortcut left of speedtest) showing inbound -> DNS safety -> matched rule -> egress with plain-language DNS diagnostics
- Hot reload, multi-mirror hedged GeoIP/GeoSite downloads with bounded 10s startup budget, and non-blocking post-start proxy-accelerated geo bootstrap (so VP-Core comes online in <1s even on slow fresh setups)
- Full import/export support for Clash rules, JSON arrays, and Clash Verge snippets

### 🎨 User Interface & Internationalization (i18n)
- Streamlined **Settings** (incorporating Privacy/Security, Plugin Store, and Storage Cleanup scanning stale `data/run/` & kernel `.backup`/archives), **About**, unified single-card Rules modal with table/raw-text tabs and pop-out rule editor, cross-shard SQL Top-K node pagination, mirrored gradient area traffic waveform with hover inspection, reverse-sorted Traffic Ranking, compact two-row Node Pool / Sources toolbars, and unified `data/vproxy.yaml` hot-reload config sync
- Multilingual interface supporting **English**, **Simplified Chinese**, **Traditional Chinese**, and **Japanese**
- Auto-detects system locale (`LANG` / `LC_*`) and falls back to English in non-Chinese environments
- 5 curated color themes + dark mode toggle
- Vector icon consistency and DPI-aware scaling (85% to 140%)
- Windows system tray, single-instance mutex, and local loopback firewall auto-configuration
- Kernel management drawer with online updates, historical release rollback modal (`list_history` + SHA-256 verified replacement across all 5 cores), and lightweight kernel-free Windows installer packaging

### 🔌 Developer & API Services
- Local RESTful HTTP API (default `127.0.0.1:8080`, secured via Bearer token) with Clash-compatible `/proxies`, `/proxies/{name}/delay`, and batch `POST /proxies/delay` endpoints
- Remote publisher service for cluster node distribution

## Supported Protocols

**Parsing** (share links / subscriptions / Clash YAML / Base64 / mixed text):
`ss` `ssr` `vmess` `vless` `trojan` `anytls` `hysteria` `hysteria2/hy2` `tuic` `wireguard/wg/awg` `socks5` `http(s)` `masque` `snell` `naive(+https/+quic)` `mieru` `ssh` `tailscale` `juicity` `shadowtls` `openvpn`

**Connection** (kernels are picked automatically per node, see [Architecture & Kernel Routing](docs/architecture.md)):

| Kernel | Supported protocols |
| :--- | :--- |
| VP-Core (native core) | `ss` `ssr` `vmess` `vless` `trojan` `snell` `hysteria2` `tuic` `juicity` `anytls` `mieru` `naive` `ssh` `brook` `wireguard` `masque` `openvpn` `http(s)` `socks5` |
| Mihomo | `ss` `ssr` `vmess` `vless` `trojan` `hysteria` `hysteria2` `tuic` `anytls` `snell` `mieru` `openvpn` `wireguard` `masque` `http(s)` `socks5` |
| sing-box | `ss` `vmess` `vless` `trojan` `hysteria2` `tuic` `anytls` `ssh` `wireguard` `http(s)` `socks5` |
| Xray | `ss` `vmess` `vless` `trojan` `http(s)` `socks5` |
| Meow | `ss` `vmess` `vless` `trojan` `hysteria2` `snell` `anytls` `http(s)` `socks5` |

Routing notes: `snell` prefers Mihomo, `ssh` prefers sing-box, `naive` and `juicity` run exclusively on VP-Core (Mihomo lacks them and sing-box removed juicity in 1.12), `openvpn` prefers the native VP-Core outbound (verified against VPN Gate, Mihomo fallback); the `xhttp/splithttp` transport is VP-Core-only and automatically reroutes to VP-Core. Parsed protocols without an installable kernel are flagged in the UI instead of being silently dropped.

## Documentation

- [Architecture & Kernel Routing](docs/architecture.md) — module map, protocol × kernel matrix, kernel preference & fallback rules (single source of truth for current behavior)
- [OpenWrt Deployment Guide](docs/openwrt.md) · [macOS TUN Guide](docs/macos-tun.md) · [Daemon-First / Tray Memory RFC](docs/front-back-separation-rfc.md)
- [Release Notes](RELEASE_NOTES.md)
- Historical design documents (decision logs only, not current state): [design.md](design.md) · [requirements.md](requirements.md) · [tasks.md](tasks.md)

## Building from Source

### Prerequisites

Ensure you have Rust stable installed:
```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

### Windows (Scoop One-Line Install)
```powershell
# Install directly via GitHub Raw manifest without adding extra buckets
scoop install https://raw.githubusercontent.com/mateo-ki/vproxy/main/vproxy.json

# Update in the future
scoop update vproxy
```

### Windows Build
```bash
cargo build --release
```

### Linux
```bash
# Build binary
cargo build --release

# Package AppImage, DEB, and RPM
./scripts/build_linux_packages.sh
```

## OpenWrt Microservice Integration

VProxy natively supports OpenWrt router environments (x86_64 soft routers and ARM64 hardware routers), running as an ultra-lightweight headless microservice (~20MB memory footprint), automatically supplying **OpenClash**, **PassWall**, and **SSR-Plus** with purified, auto-failover, low-latency node pools.

- **Fast Installation**: Download the architecture `.ipk` and universal LuCI `.ipk`, then run `opkg install ./vproxy_*.ipk ./luci-app-vproxy_*.ipk` on your router;
- **Native LuCI Web GUI**: Navigate to `Services` ➔ `VProxy` in OpenWrt LuCI to inspect node health, trigger speedtests, manage sources, and tune microservice parameters;
- **Procd & UCI Integration**: Configured via `/etc/config/vproxy`, auto-restarted by `procd` (`/etc/init.d/vproxy`) within 5 seconds upon crash;
- **Router Plugins**: Point your OpenClash / PassWall subscription URL to `http://127.0.0.1:8080/api/export/clash?quality_only=true&limit=60` to enjoy continuous high-quality proxy node feeds;
- **Complete Documentation**: See the detailed [OpenWrt Deployment Guide](docs/openwrt.md).

## Disclaimer

1. **Purpose & Compliance**: This project is an open-source technical client tool licensed under the MIT License, developed exclusively for educational purposes, network protocol research, and network benchmarking. Users must strictly comply with local laws and regulations. Using this software for any unlawful or malicious activities is strictly prohibited. Users bear all legal liabilities and consequences; authors, contributors, and distributors assume no liability whatsoever.
2. **No Proxy Service Provided**: This project does not provide, host, distribute, or resell any proxy nodes, network routing, VPN services, or cross-border network acceleration. All nodes, subscriptions, and rules utilized within the application are strictly collected, imported, and configured by the users themselves.
3. **Zero Telemetry & Local Privacy**: This project adheres strictly to a zero-telemetry policy. There are no tracking, analytics, reporting, or profiling modules in the codebase. All configurations, node records, routing rules, and benchmark logs reside exclusively on the user's local disk (`data/` directory) and are never uploaded to any remote servers. The uninstaller does not forcefully delete local user databases.
4. **Transparent Network Activity**: In standard operation, network activity is strictly limited to inbound data retrieval: fetching user-specified subscriptions, detecting the public egress IP, checking and downloading application updates from official repositories, downloading proxy kernels and GeoIP/GeoSite rule databases, and performing DNS resolution for routing health checks.
5. **Explicit User-Initiated Outbound Data**: Beyond default inbound operations, data is only transmitted externally upon explicit manual user interaction: ① Publishing verified nodes to a user-configured self-hosted Web backend; ② Explicitly requesting an IP risk & geolocation inspection (which queries third-party providers ipinfo.io, ip-api.com, and ipwho.is).
6. **Third-Party Kernels & Rules**: Third-party proxy engines (VP-Core, Mihomo, sing-box, Xray, Meow, etc.) and Geo databases are standalone open-source projects maintained by their respective upstreams under their own licenses. Displayed latencies, throughput speeds, and health metrics represent point-in-time local benchmark measurements and do not constitute a guarantee of future stability, availability, or performance.

## License

MIT License. See [LICENSE](LICENSE).
