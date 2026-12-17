# Polaris

<div align="center">

**简体中文** · [English](README.en.md) · [繁體中文](README.zh-TW.md) · [Русский](README.ru.md) · [فارسی](README.fa.md)

[![release](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fapi.github.com%2Frepos%2Fpolaris-arch%2FPolaris%2Freleases%2Flatest&query=%24.tag_name&style=flat-square&color=0E98A4&label=release)](https://github.com/polaris-arch/Polaris/releases/latest)
[![sing-box](https://img.shields.io/badge/sing--box-1.15-0E98A4?style=flat-square)](https://github.com/polaris-arch/sing-box-polaris)
[![platform](https://img.shields.io/badge/platform-Windows%20%C2%B7%20macOS%20%C2%B7%20Linux%20%C2%B7%20Android-0E98A4?style=flat-square)](#安装)
[![license](https://img.shields.io/badge/license-MIT-0E98A4?style=flat-square)](LICENSE)
[![stars](https://img.shields.io/badge/dynamic/json?url=https%3A%2F%2Fapi.github.com%2Frepos%2Fpolaris-arch%2FPolaris&query=%24.stargazers_count&style=flat-square&color=0E98A4&label=stars)](https://github.com/polaris-arch/Polaris/stargazers)

</div>

**Polaris（北极星）** 是一款基于 [sing-box-polaris](https://github.com/polaris-arch/sing-box-polaris) 的跨平台代理客户端。管理节点和订阅，按规则分流，并查看连接、出口和实时流量。

[发布与下载](https://github.com/polaris-arch/Polaris/releases) · [桌面与 Android 构建](docs/build-and-package.md) · [iOS / iPadOS 自行签名](docs/ios-source-build.md) · [使用排障](docs/troubleshooting.md)

## 获取 Polaris

有对应平台安装包时，可从 [GitHub Releases](https://github.com/polaris-arch/Polaris/releases) 下载；以该版本实际提供的附件为准。若暂未提供所需安装包，可按构建文档自行构建。

| 平台 | 获取方式 |
|---|---|
| macOS | DMG，按 Apple Silicon / Intel 选择 |
| Windows | x64 安装版或便携版 |
| Linux | amd64 DEB 或 AppImage |
| Android | ARM64、ARMv7 或通用 APK（两种 ARM 架构，不含 x86） |
| iOS / iPadOS | 自行构建和签名；不提供公开 IPA |

## 界面预览

### 桌面端

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/zh-CN/dark/home.webp">
  <img src="docs/screenshots/zh-CN/light/home.webp" alt="桌面首页">
</picture>

<details>
<summary>更多桌面界面</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/zh-CN/dark/nodes.webp">
  <img src="docs/screenshots/zh-CN/light/nodes.webp" width="46%" alt="节点管理">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/zh-CN/dark/rules.webp">
  <img src="docs/screenshots/zh-CN/light/rules.webp" width="46%" alt="分流规则">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/zh-CN/dark/connections.webp">
  <img src="docs/screenshots/zh-CN/light/connections.webp" width="46%" alt="实时连接">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/zh-CN/dark/settings.webp">
  <img src="docs/screenshots/zh-CN/light/settings.webp" width="46%" alt="设置">
</picture>

</details>

### 移动端

**Android 竖屏**

<p align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/zh-CN/dark/mobile-home.webp">
  <img src="docs/screenshots/zh-CN/light/mobile-home.webp" width="30%" alt="移动首页">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/zh-CN/dark/mobile-nodes.webp">
  <img src="docs/screenshots/zh-CN/light/mobile-nodes.webp" width="30%" alt="节点与订阅">
</picture>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/zh-CN/dark/mobile-rules.webp">
  <img src="docs/screenshots/zh-CN/light/mobile-rules.webp" width="30%" alt="分流规则">
</picture>
</p>

<details>
<summary>iPhone Duo 展开布局（模拟）</summary>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshots/zh-CN/dark/mobile-iphone-duo.webp">
  <img src="docs/screenshots/zh-CN/light/mobile-iphone-duo.webp" width="640" alt="iPhone Duo 展开时的活动页，右侧为应用导航。">
</picture>

</details>

截图由 Polaris 开发版前端使用示例数据渲染，随 GitHub 外观切换浅色或深色。Duo 为模拟展开布局，不含 iOS 系统控件。

## 功能

- **接管与分流**：TUN 接管；桌面支持系统代理和本地端口。提供智能、全局、直连模式和自定义分流规则。
- **节点与组网**：管理订阅、自建节点及组网连接，支持节点测速。
- **连接诊断**：查看连接拓扑、规则命中与实时日志，按需检测流媒体和 AI 服务可用性。
- **DNS 与配置**：支持 FakeIP、DoH / DoT、配置备份与恢复。

<details>
<summary>完整能力与协议</summary>

| 领域 | 能力 |
|---|---|
| 接管方式 | TUN · 系统代理 / 本地端口（桌面） |
| 分流 | 智能 / 全局 / 直连 · 自定义规则 · 应用分流 · 地区分流（智能模式，含回国） |
| 普通代理 | VLESS · VMess · Trojan · Hysteria 2 / 1 · TUIC · Shadowsocks · AnyTLS · Naive · Snell · SOCKS · HTTP · SSH · Tor[1](#tor-note) |
| 组网接入[2](#mesh-note) | WireGuard · Tailscale · WARP (WireGuard) · OpenConnect · OpenVPN · MASQUE[3](#masque-note) |
| DNS | FakeIP · DoH / DoT · 节点域名解析竞速 |
| 网络控制 | IPv6 开关 · 浏览器 DoH 拦截 · WebRTC 策略（仅 TUN） |
| 诊断 | 连接拓扑 · 实时日志 · 节点测速与进度 · 规则命中展示 · 流媒体与 AI 解锁检测 |
| 运维 | 订阅管理 · 配置备份恢复与确认 · 隐私锁 · 桌面托盘驻留 |
| 应用更新 | 正式版 / 测试版通道 · 可重新下载当前版本 · 安装包摘要校验与缺失提示 |
| 桌面内存优化 | 启用自动轻量模式后，主窗口连续隐藏或最小化 10 分钟会释放主 WebView；统计、连接与日志按需订阅 |

<a id="tor-note"></a>

1. Tor 需要可用的 Tor 可执行程序；平台上的实际运行条件须另行满足。

<a id="mesh-note"></a>

2. 组网添加入口包含 OpenConnect、OpenVPN 和 MASQUE；内网路由能力还取决于所配置的内网网段（meshRoutes），不能仅凭入口归类判断。

<a id="masque-note"></a>

3. MASQUE 使用 sing-box 自有实现，不支持 Cloudflare 官方的 MASQUE 接入（包括 WARP 的 MASQUE 接入）。此限制仅针对该接入方式。

</details>

## 安装

下载时如有 `SHA256SUMS`，请核对文件摘要。Windows 如缺少 WebView2，请安装[微软官方 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/)。

### macOS 首次安装

macOS 可能提示应用「已损坏」或「无法验证开发者」。未签名或未经公证的
构建可能被阻止，但这些提示不能证明文件安全，也可能涉及损坏或恶意修改。

1. 安装前，确认 DMG 来自项目官方 Release，且是预期的平台和版本。
若发布方提供校验和，请核对；校验和一致不等于没有恶意软件。
自行构建时，应先核实源代码来源及构建过程。来源或完整性无法确认，
或校验和不匹配时，请停止，不要绕过警告。

2. 核实后，将 Polaris 拖入右侧的「应用程序 (Applications)」文件夹，
再尝试正常打开。

3. 若仅因开发者无法验证而被阻止，且你信任已核实的构建，可使用 macOS
提供的「系统设置 → 隐私与安全性 → 仍要打开」（若可用），阅读并
确认系统提示。界面可能因系统版本而异。

若提示「已损坏」、检测到恶意软件，或仍无法打开，请停止，重新从官方
来源获取并核对文件，或向项目维护者求助。不要清除隔离属性或关闭系统
安全保护来强行打开。每次手动替换都应重新核实文件。

[README First.txt](packaging/macos-dmg-open-guide.txt) · [Apple Support](https://support.apple.com/en-us/102445)

### Windows 首次安装

SmartScreen 提示时选择「更多信息」→「仍要运行」。

## 构建

完整构建步骤、依赖与打包约定见[桌面与 Android](docs/build-and-package.md)、[iOS / iPadOS](docs/ios-source-build.md)及[移动内核与工具链](scripts/mobile-core/README.md)。iOS 自签需要具备 Network Extension 能力的 Apple Developer Program 账号和匹配的签名配置；免费 Personal Team 不适用。

## 架构

```
ui/          React + Zustand + Vite + Tailwind
src-tauri/   Tauri 2 主进程
crates/      domain crates（config-engine / core-supervisor / helper / updater / …）
resources/   sing-box 内核 + libcronet（构建期拉取，不入库）
```

桌面端（Windows / macOS / Linux）内核以 sidecar 子进程运行，经 gRPC 管理面通信。需要特权的 TUN 起核与系统接管委托三平台
Rust helper；无需 helper 的 System Proxy 路径由应用侧 `system-integration` 直接管理并负责回滚。

Android 将 libbox 载入应用进程，采用移动端 VPN 集成，不使用上述桌面 sidecar/helper 路径。

## 文档

| 文件 | 内容 |
|---|---|
| [docs/architecture.md](docs/architecture.md) | 当前分层、运行事务、DNS/路由、特权边界与大文件判定准则 |
| [docs/build-and-package.md](docs/build-and-package.md) | 构建、持续集成、打包检查和更新包选择 |
| [docs/troubleshooting.md](docs/troubleshooting.md) | MASQUE 兼容限制、首次安装提示、白屏 / 花屏 / GPU 崩溃排障 |

## 上游

| 项目 | 用途 |
|---|---|
| [sing-box-polaris（实际使用的 fork）](https://github.com/polaris-arch/sing-box-polaris) | 实际使用的内核 fork；冻结源码、版本及 sing-box-polaris 资产以所选构建清单为准 |
| [sing-box（原始上游）](https://github.com/SagerNet/sing-box) | 原始上游项目与技术来源；保留致谢 |
| [Tauri 2](https://github.com/tauri-apps/tauri) | 桌面运行时 |
| [cronet-go](https://github.com/SagerNet/cronet-go) | NaiveProxy 的 libcronet |
| [sing-box-dashboard](https://github.com/SagerNet/sing-box-dashboard) | 内置面板 |
| [meta-rules-dat](https://github.com/MetaCubeX/meta-rules-dat) | 规则集与地理数据（`.srs`） |

各组件版权归其作者。以子进程 / 二进制形式集成的组件见 `NOTICE`；链进产物的源码级依赖
（Tauri / React / 数百个 Rust crate）逐包登记在 `THIRD-PARTY-LICENSES.md`。

## 适用范围与免责声明

Polaris 是通用网络代理客户端与诊断工具，不提供、销售或维护代理节点、订阅及网络服务。请仅在遵守
所在地法律法规、服务条款与所在网络管理制度，并已取得必要授权的场景中使用；不得用于未经授权的访问、
侵害他人权益或其它违法滥用。使用者应自行评估配置、节点和第三方资源的可信度，并对使用行为及其后果负责。

本软件按“现状”提供，不承诺网络可用性、匿名性、安全性、特定服务可访问性或数据完整性。TUN、系统代理、
DNS 与路由修改可能暂时影响网络连接；进行重要操作前请备份配置。除适用法律另有强制规定外，维护者与贡献者
不对因使用或无法使用本软件产生的直接或间接损失承担责任。本说明不构成法律或其它专业意见。

## 许可

Polaris 自身源码 MIT（见 `LICENSE`）。**但产物的分发条款按平台不同**：

- **桌面（Windows / macOS / Linux）：MIT。** sing-box（GPLv3）以 sidecar 子进程形式集成，
  按 mere-aggregation 立场不影响本项目许可。**该立场未经法院检验**，见 `NOTICE`。
- **Android：整体 GPLv3。** 该平台上 sing-box 只能以 libbox 形态载入应用进程
  （tun 描述符只能经进程内接口获得），mere aggregation 不成立；Kotlin 侧亦移植自 GPLv3 的
  sing-box-for-android。取用 APK 的人得到 GPLv3，只取本仓 MIT 源文件的人仍得到 MIT。

第三方组件与完整论述见 `NOTICE`。

## Star 趋势

<a href="https://www.star-history.com/?repos=polaris-arch%2FPolaris&type=date&legend=top-left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=polaris-arch/Polaris&type=date&theme=dark&legend=top-left" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=polaris-arch/Polaris&type=date&theme=light&legend=top-left" />
    <img alt="Polaris Star History Chart" src="https://api.star-history.com/chart?repos=polaris-arch/Polaris&type=date&theme=light&legend=top-left" />
  </picture>
</a>
