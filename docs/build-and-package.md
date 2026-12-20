# 构建与打包

<div align="center">

**简体中文** · [English](build-and-package.en.md)

</div>

面向维护者的构建与打包指南。安装与日常使用见 [README](../README.md)。

## 构建

### 工具链要求

| 工具 | 版本 | 用途 |
|---|---|---|
| Rust | 1.100.1（[工具链配置](../rust-toolchain.toml)） | 编译后端和 Rust 工作区 |
| Node.js | 24 或更高版本（CI 使用 Node.js 26） | 前端构建、下载脚本、移动组件构建与收据核验 |
| pnpm | 12.26.0（见 `ui/package.json`） | 前端包管理（`ui/`）。`tauri build` 的 `beforeBuildCommand` 直接调用 `pnpm`，须在 PATH 上 |
| Go | 所选构建路径源码清单的 `goVersion` | 源码构建与二进制构建信息检查；桌面、移动端输入分开维护 |
| [Tauri CLI 2](https://v2.tauri.app/) | 见 `scripts/tauri-cli.version` | 全局 CLI 执行 `tauri build` 打包 |

在仓库根安装全局 CLI。桌面和 Android CI 使用同一版本。

```bash
npm install -g "@tauri-apps/cli@$(cat scripts/tauri-cli.version)"
tauri --version
```

### 系统依赖

**Linux**（Tauri 2 WebKitGTK 4.1 栈，Debian/Ubuntu）：

```bash
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev \
  librsvg2-dev libglib2.0-dev libsoup-3.0-dev libjavascriptcoregtk-4.1-dev \
  libdbus-1-dev pkg-config
```

**macOS**：13.0+（Ventura，BTM「允许后台」三级探测需要），Xcode Command Line Tools。
**Windows**：MSVC Build Tools（Visual Studio Build Tools 2022 + Windows 10/11 SDK），并准备 CMake 与 NASM（CI 固定 NASM 3.02，来源与摘要见 `.github/workflows/ci.yml`）。

原生 Rust 构建还需要 `protoc`（`crates/singbox-grpc/build.rs`）。运行 `node scripts/fetch-protoc.mjs` 获取脚本固定版本与摘要的工具；本地执行只打印 `bin` 目录，不会自动修改当前 shell 的 PATH。把打印出的目录加入 PATH，再用 `protoc --version` 核对（当前 `libprotoc 36.2`）。此步骤应在 `cargo` / `tauri` 构建前完成。

### Rust workspace（开发门禁）

```bash
cargo build --workspace        # 编译
cargo clippy --workspace --all-targets -- -D warnings
POLARIS_NO_KERNEL_RUN=1 cargo test --workspace --no-fail-fast
cargo fmt --all -- --check     # 格式
```

本机测试跳过启动随包 Core 的用例，这些用例由 CI 执行。完整检查与交叉编译参数见
[Rust CI](../.github/workflows/ci.yml)。

### 前端工具链与 AST 测试

前端当前使用 React 19、TypeScript 7、Vite 8、Vitest 4 与 Tailwind CSS 4。安装、构建和测试统一使用
`ui/package.json` 的 `packageManager` 字段指定的 pnpm 12.26.0：

```bash
cd ui
npx pnpm@12.26.0 install --frozen-lockfile
npx pnpm@12.26.0 run build
npx pnpm@12.26.0 test
```

TypeScript 7 不再沿用旧的 `createSourceFile(..., ScriptTarget, ..., ScriptKind)` 测试入口。
仓库的结构化源码门统一经 `ui/src/test/ts-compiler.ts` 使用原生
`typescript/unstable/sync`、`typescript/unstable/fs` 与 `typescript/unstable/ast`；调用方只使用
`parseSourceFile(fileName, text)`。新增 AST 门不得重新引入旧编译器调用形态或直接维护另一套兼容层。

### 资源拉取（sing-box 核 / cronet / 面板）

桌面打包从 `src-tauri/core-manifest.json` 读取 `desktopRelease`，对应 `scripts/desktop-core/release-contract.json`。移动端使用 `scripts/mobile-core/source-contract.json`。两者分别固定 [sing-box-polaris](https://github.com/polaris-arch/sing-box-polaris) 的源码提交和源码树。

开发联调用带 `.dev.N` 后缀的版本，无需创建标签或 Release。维护者用有权读取 Core 构建产物的 `gh` 登录后，在 App 仓库执行以下命令。

```bash
# 只更新手机源码锁
node scripts/desktop-core/import-release.mjs --development "$version" "$commit"
# 桌面和手机同源。最后可列出多个 Core build.yml 运行编号
node scripts/desktop-core/import-release.mjs --development "$version" "$commit" "$run_id"
```

`commit` 使用完整的 40 位提交号。桌面从指定运行选取四个平台同一版本、同一源码的原始归档，分别记录运行编号、尝试次数、产物编号及摘要。手机按提交取源，复核源码树。原件过期时请从相同源码重新生成缺失项，并重新导入。

```bash
# 本地 Linux 资源准备；其它平台为 win、mac-x64、mac-arm64
node scripts/fetch-core.mjs --platform=linux
node scripts/fetch-dashboard.mjs
```

`fetch-core` 验证固定输入后放入 `resources/<平台>/`；Linux / Windows 的 Cronet 动态库随同一发布归档取得，
并须符合合同摘要；macOS 为静态链接。`fetch-dashboard` 从固定 commit 获取 sing-box 面板，验证归档字节数与 SHA256，
并在复用或落盘前核对清理后的完整文件清单摘要。
资源不入库；Tauri 打包配置引用的文件必须事先准备好，不能把获取资源视作运行期在线换核功能。

#### 发布打包

`package.yml` 的各平台构建任务直接运行 `node scripts/fetch-core.mjs`（默认四平台），在 macOS 宿主上同时观测发布核的
codesign 并记入收据；不能用本机仅下载一个平台的结果替代发布验收。

`tauri.conf.json` 没有 `build.beforeBundleCommand`；`tauri build` 不会代替手动准备上述资源。
CI 在 fetch 后通过 `node scripts/verify-packaging.mjs confs` 检查资源存在且非空，
产物仍须通过后续 payload / assets 与原生验收。下载成功、摘要正确和运行验收是不同检查。

正式候选在 Core 冻结后由已验收的标签构建并发布。维护者运行 `node scripts/desktop-core/import-release.mjs --tag <内核标签>`，从公开 Release 和索引导入桌面资产，同时将移动端切到对应的注解标签。导入命令会更新 `desktopRelease` 与 NOTICE。运行 `node scripts/desktop-core/import-release.mjs --check` 可复核生成结果。正式发布不接受开发输入。

### 打包出安装包

以下文件名为打包约定；可下载文件以 [GitHub Releases](https://github.com/polaris-arch/Polaris/releases) 为准。

以下为单平台本地完整准备顺序，须在对应操作系统、干净且已提交的源码 checkout 根目录执行，并先满足上文工具链与系统依赖。`platform` 只选当前目标，macOS 可显式选择 Intel 目标；Windows 使用已具备 MSVC 环境的 Git Bash。

```bash
# Bash; on Windows use Git Bash with the MSVC build environment available.
set -euo pipefail
platform=linux  # linux | win | mac-arm64 | mac-x64
case "$platform" in
  linux) target=x86_64-unknown-linux-gnu; conf=linux; helper=polaris-helper ;;
  win) target=x86_64-pc-windows-msvc; conf=windows; helper=polaris-helper.exe ;;
  mac-arm64) target=aarch64-apple-darwin; conf=macos-arm64; helper=polaris-helper ;;
  mac-x64) target=x86_64-apple-darwin; conf=macos-x64; helper=polaris-helper ;;
  *) echo "Unsupported platform" >&2; exit 1 ;;
esac
npm install -g "@tauri-apps/cli@$(cat scripts/tauri-cli.version)"
pnpm --dir ui install --frozen-lockfile
# protoc must already be on PATH as described under system dependencies.
protoc --version
export POLARIS_BUILD_ID="$(git rev-parse HEAD)"
node scripts/fetch-core.mjs --platform="$platform"
node scripts/fetch-dashboard.mjs
args=(--target "$target")
out="target/$target/release"
case "$platform" in
  linux|win)
    test "$(rustc -vV | sed -n 's/^host: //p')" = "$target"
    args=(); out=target/release ;;
  mac-*) rustup target add "$target" ;;
esac
cargo build --release -p polaris-helper --bin polaris-helper "${args[@]}"
mkdir -p "resources/$platform"
cp "$out/$helper" "resources/$platform/$helper"
case "$platform" in
  mac-*)
    if ! codesign --verify --strict "resources/$platform/$helper"; then
      codesign --force --sign - --timestamp=none "resources/$platform/$helper"
    fi
    codesign --verify --strict "resources/$platform/$helper" ;;
  win)
    cargo build --release -p polaris-windows-cleaner --bin polaris-helper-setup
    cp "$out/polaris-helper-setup.exe" resources/win/polaris-helper-setup.exe ;;
esac
node scripts/prepare-core-identity.mjs --platform="$platform"
export POLARIS_CORE_IDENTITY_FILE="$PWD/resources/$platform/core-manifest.json"
tauri build --config "src-tauri/tauri.$conf.conf.json" "${args[@]}"
node scripts/prepare-core-identity.mjs --platform="$platform" --mode=verify
```

helper、Windows cleaner 和 App 必须共享同一 `POLARIS_BUILD_ID`。macOS 的 helper 先做 ad-hoc 密封，再生成安装身份；这不是 Developer ID 签名或公证。`prepare-core-identity.mjs` 冻结实际随包字节，App 编译消费同一清单；后续改动 helper/内核字节必须重新准备并重编 App，不能只替换文件。缺少身份输入时分析构建可能产生不可用占位，不应把编译通过当作可安装运行的完整包。正式发布还需同一候选的原生验收包、payload/assets/inventory、签名与完整发布 DAG；本地步骤不替代这些门禁。`verify-packaging.mjs confs` 会检查四个平台的资源目录，需要全部四套资源准备齐全；它不是此单平台构建步骤的一部分。

#### 本地快速验收包

要在测试机上验证改动又不想等 `package.yml` 时，在对应宿主上运行：

```bash
node scripts/local-package.mjs --platform=linux      # Linux 宿主，出 deb
node scripts/local-package.mjs --platform=win        # Linux 宿主，经 cargo-xwin 交叉编译 NSIS
node scripts/local-package.mjs --platform=mac-arm64  # Apple 芯片 macOS 宿主，出已 ad-hoc 密封的 .app
```

脚本按上面的顺序准备资源、helper 与安装身份，并补做 Windows 静态 CRT 检查与 macOS bundle 密封。已有资源能通过离线收据与固定字节校验时跳过 `fetch-core`，以免消耗每小时 60 次的匿名 GitHub API 额度。它使用轻量构型（`lto=off`、`codegen-units=16`），产物只供测试机安装，不得分发，也不替代 CI 与正式发布门禁。Windows 交叉编译另需 `cargo-xwin`、`nsis`、`lld`、`llvm` 与 `ninja`，首次运行会下载微软 CRT/SDK（即接受其许可）；Tauri 官方把这条路径列为后备方案，Windows 专属的输入冻结与首编证据仍只在 CI 上做。

产物保存在**仓库根**的 `target/release/bundle/`（本仓是 cargo workspace，workspace 根在仓库根，
故**不是** `src-tauri/target/`）；传了 `--target <triple>` 时再下沉一层：`target/<triple>/release/bundle/`。

| 平台 | 产物 | 形态 |
|---|---|---|
| Linux | `Polaris_<版本>_amd64-linux.deb` / `Polaris_<版本>_amd64-linux.AppImage` | deb 包 + AppImage（单文件免装） |
| macOS | `Polaris_<版本>_aarch64-mac.dmg` / `Polaris_<版本>_x64-mac.dmg` | 按架构分别打包；表中为发布文件名 |
| Windows | `Polaris_<版本>_x64-win-setup.exe` | NSIS 安装器（WebView2 downloadBootstrapper，不内嵌 Runtime） |
| Windows | `Polaris_<版本>_x64-win-Portable.zip` | 便携版（解压即用，自带 `resources/` + `portable.marker` 形态标记） |

portable 由 `package.yml` 在 Windows 构建任务中从 `target/release/polaris.exe` + `resources/` 额外打 zip，
本地单跑上面那条 `tauri build` 不会有。

正式发布文件名统一为 `Polaris_<版本>_<架构>-<平台>[-<形态>].<扩展名>`。
`package.yml` 在产物校验前规范化 macOS、Linux 与 Windows 的文件名；本地单跑 `tauri build`
仍得到 Tauri 默认文件名。版本来自 `src-tauri/tauri.conf.json`，不使用 CI 运行标签代替版本。
桌面草稿先核六份资产；最终发布必须包含六份桌面资产、下列三份 Android APK 与 `SHA256SUMS`。
`scripts/release-assets.mjs` 定义命名及集合，`verify-packaging.mjs assets --label release-all`
核对完整集合、版本、体积与逐项摘要，旧名副本与额外文件均拒绝。

需要验收将要公开的原件时，在冻结的 App 提交上创建带 `Release-Draft: true` trailer 的注释标签，例如
`git tag -a v1.0.0 "$app_sha" -m 'Polaris v1.0.0' -m 'Release-Draft: true'`。推送标签后，Package 构建并核验桌面安装包和正式签名 APK，完成后保留草稿。普通标签核验后自动公开。

从已核验的草稿取包验收，将 Package 摘要中的标签对象、App SHA、草稿 ID 和 `SHA256SUMS` 的 SHA-256 记入验收记录。通过后用 `gh` 复核远端标签对象及指向的提交、同一草稿 ID、清单摘要，以及完整资产集合和逐项摘要。确认一致后用 `gh api --method PATCH "repos/$repo/releases/$release_id" -F draft=false` 公开原草稿，沿用已验原件。

每次发布移动端新包时，Android 的 `bundle.android.versionCode` 与 iOS 的 `CFBundleVersion`
须分别高于同一应用身份已分发的最高值。Android 在 `src-tauri/tauri.android.conf.json` 设置，
iOS 在 `src-tauri/tauri.ios.conf.json`、XcodeGen 的 `project.yml`、主 App 和 PacketTunnel 的 Info.plist 保持一致。
发布标签、APK 名称和 iOS 显示版本仍使用公开版本。

### 桌面端配置迁移

macOS、Windows 和 Linux 使用 `com.polarisarch.polaris` 作为应用标识和配置目录名。断开连接、退出旧版，再用新版安装件替换原应用。Windows 已安装版通过新版 NSIS 安装器更新，保留现有 Helper 服务。

首次启动请使用原登录用户。仅旧标识 `com.polaris.app` 下有配置时，Polaris 自动迁入配置和规则，读回核对成功后清理已迁移的旧文件及空目录。助手授权和上次接管的状态不会随配置迁移。

两个目录都有配置时，继续使用新版配置并保留旧版原件。可从启动提示或「设置 → 备份 → 导入」选择「预览旧版配置」，勾选需要恢复的类别后确认。也可以选择已有的 `.polaris-backup` 文件。

Windows 请从普通桌面启动 Polaris。若管理员代建了配置目录，检查 `%APPDATA%\com.polarisarch.polaris\polaris` 的所有者是否为运行 Polaris 的用户。即使访问权限相同，管理员组所有的目录也会导致首次 TUN 和设置里的助手修复在用户登记阶段失败。

若旧版尚未还原系统代理或 DNS，请先用旧版恢复并正常退出，再启动新版。受管 Tailscale 节点的登录状态和收件绑定原目录，切换前请先从旧版另存所需文件。新版保留这些原件，使用相关节点时可能需要重新登录。

系统代理和手动模式可直接使用随包内核。首次使用 TUN 等依赖 Helper 的功能时，新配置目录可能需要重新获得系统授权。确认配置及连接正常后再处理旧的便携副本或旧应用数据。

### 移动端配置迁移

Android 和 iOS 的正式包使用 `com.polarisarch.polaris`，调试包使用 `com.polarisarch.polaris.debug`。从旧标识迁移时，在旧版的「设置 → 备份」导出所需类别，保存 `.polaris-backup` 文件。关闭旧版的自动连接并断开 VPN，在新版同一页面导入文件，预览并恢复所选类别。新版首次连接时按系统提示授予 VPN 权限。保留旧版和备份，直到确认新版配置和连接正常。

### 移动端源码构建前置条件

先用固定的 sing-box-polaris 源码、Go 和 gomobile/gobind 生成移动端绑定组件，再通过组件及原始收据的核验供 App 使用。输入版本和完整参数见 [source-contract.json](../scripts/mobile-core/source-contract.json) 和 [移动内核构建说明](../scripts/mobile-core/README.md)。

- **Android 绑定组件**：API 24 AAR，Java 17（CI 固定 17.0.21+100000002）、稳定 NDK r30（完整来源版本 30.0.16248370）。AAR 含 ARM64、ARMv7、x86、x86_64 四种 ABI；这不扩大正式 APK 的两种 ARM ABI 范围。
- **Android App**：Gradle 使用 JDK 21，SDK/Build Tools 当前为 37 / 37.0.0；Rust 使用 [android-rust-ndk.version](../scripts/android-rust-ndk.version) 固定的 27.3.13750724，不能与绑定组件 NDK 混用。App 最低 API 24。
- 本地构建 Android 组件时，先运行 `node scripts/mobile-core/producer.mjs android`，显式提供源码、Go、gomobile、gobind、SDK、NDK、JDK、工作目录和缓存路径。再运行 `node scripts/mobile-core/mobile-consumption.mjs materialize-android`，核验组件和收据后写入 App 输入。托管 CI 通过 `node scripts/mobile-core/android-ci.mjs` 检查源码与工具并准备空的工作槽位，再直接调用 Node 生产和消费入口，每轮重建组件。
- **iOS / iPadOS**：源构建入口、固定 Xcode/SDK、ARM64 设备与模拟器目标及个人签名条件见 [iOS 源码构建](ios-source-build.md)。

### Android 当前源码签名发布构建

调试 APK 沿用 `node scripts/build-android-apk.mjs --debug --apk --target aarch64`。交互调试可运行 `POLARIS_TAURI_CLI="$(command -v tauri)" tauri android dev --open`，让 Gradle 使用已安装的固定版本 CLI，再从 Android Studio 部署。Tauri CLI 的直接部署会按 Kotlin/JNI 命名空间推算包名，Android Studio 按 Gradle 生成的实际安装标识部署。

| ABI | 当前源码打包名（非已发布清单） |
|---|---|
| ARMv8 | `Polaris_<版本>_arm64-v8a-android.apk` |
| ARMv7 | `Polaris_<版本>_armeabi-v7a-android.apk` |
| ARMv8 + ARMv7（universal，不含 x86） | `Polaris_<版本>_universal-android.apk` |

`android.yml` 在桌面草稿通过后构建三个正式签名 APK：

```bash
node scripts/build-android-apk.mjs --apk --split-per-abi --target aarch64 armv7 --ci
node scripts/build-android-apk.mjs --apk --target aarch64 armv7 --ci
```

两次调用分别产出 `arm64Release` / `armRelease` 与 `universalRelease`；全部使用完整 Rust release
构型、R8、资源裁剪、压缩 native libraries 与复制后的原生库安全剥符号。两条命令只构建
`arm64-v8a` 和 `armeabi-v7a`；release JNI 打包再排除 x86/x86_64 库，保留各 split 自己的 ABI 集合。
universal 包含两个 ARM ABI；debug 开发构型保留模拟器 ABI。
三个包逐一核 manifest 版本/应用 ID、真实 ABI 集合、每份 ELF 的架构/符号/压缩方式、R8 证据、
内核 AAR 来源原字节与正式签名证书 pin。任何签名凭据缺失即失败；风险门的未签名轻量包不能发布。
最终清单使用从草稿回读且与 Android job 固定已验签 SHA 对拍的字节，公开紧前再核完整远端 digest。
GitHub Releases 不分发 iOS 安装包。

#### 按平台筛内核（`--config` 不可省）

`src-tauri/tauri.conf.json` 的 `bundle.resources` **不含任何平台内核目录**，四个平台内核分别由
`tauri.{linux,windows,macos-arm64,macos-x64}.conf.json` 指定。理由与纪律：

- 每个安装包只包含目标平台的内核，避免携带其他平台的二进制文件。
- 合并按 RFC 7396，**数组整体替换不合并** ⇒ 往 base 加公共资源必须同步到四份，否则四个包全部静默丢失。
- **不要依赖 Tauri 隐式加载平台配置**：隐式只认固定文件名，文件一改名就静默停止合并，
  打包工具可能生成缺少内核的安装包，仅在应用运行时 `resolve_core_binary → Err` 才暴露。显式
  `--config` 下同样的改名会得到 `failed to read configuration file` 报错。
  （macOS 那份原名 `tauri.macos.conf.json` 会被隐式合并，实为 arm64 专用 ⇒ 在 Intel Mac 上裸
  `tauri build` 会打进 arm64 内核；已改名为 `tauri.macos-arm64.conf.json` 消除该隐式默认。）

这些不变量由 `node scripts/verify-packaging.mjs confs` 自动检查（CI 每次打包前跑；本机须先准备全部四个平台资源再复现）；
构建后再由 `payload` / `assets` 两个模式断言产物里恰好一份本平台内核、且产物名满足更新器选包契约。

上面这些问的都是「**该在**的东西在不在」。反方向由第四个模式 `inventory` 守 ——
**包内容白名单**：对照白名单检查包内资源文件，**发现未登记文件即失败**，
且每条登记都要写明「为什么它该在包里」（登记表见 `verify-packaging.mjs` 的 `payloadAllowRules()`）。

```bash
node scripts/verify-packaging.mjs inventory --label linux --static                 # 无需产物：conf × 工作树静态推导
node scripts/verify-packaging.mjs inventory --label linux --root target/release/bundle   # 从构建产物检查
```

配置检查会拒绝未登记的资源条目；清单检查会拒绝未登记的实际文件。规则集说明放在 `docs/`，不要放进整目录打包的 `resources/data/`。

`inventory` 只检查 `bundle.resources` 管理的内容，不检查打包工具或 linuxdeploy 带入的 ELF 文件和系统共享库。Windows 的 NSIS 不保留中间包目录，因此这里只检查 Cargo 暂存目录，不验证安装包。

## 持续集成

后续开发在 `dev` 进行，候选验收通过后合入 `polaris-main`。发行标签从已验收并合入主线的提交创建。

- **`ci.yml`** — Rust 门禁，职责 = 「改动是否正确」。三个并行 job：
  - `fmt + clippy (<os>)`：格式与 clippy（`-D warnings`）；Linux 任务还运行 rustdoc 与 Cronet 来源解析。
  - `cross-target clippy + android face`（只在 Linux）：对 Windows / macOS / Android / iOS 四个交叉目标跑
    clippy，并对 Android 目标 `cargo check -p polaris`。
    带 C 依赖的包在部分目标上被豁免（见 `scripts/cross-target-exempt.json`），它不能代替原生平台测试。
  - `build + test (<os>)`：`cargo build` 与 `cargo test`。macOS 任务也运行两组 iOS Swift 宿主测试，覆盖 VPN 生命周期、监控会话与回执逻辑。

  触发与平台：
  - 推送 `dev` 或 `polaris-main` 时跑 Linux 原生 lint、测试及交叉 clippy（纯文档改动不触发）。
    提交选用正式 Core 时，独立的原生 DNS 检查仍按现有主机矩阵运行。
  - 推送 `work/**`、提交目标为 `polaris-main` 的 PR、进入合并队列或发布时跑完整三平台矩阵。
    发布经 `package.yml` 调用，三平台通过后才可发布。
  - 如需验证 `dev` 候选的平台改动，使用 `gh workflow run ci.yml --ref dev`；只确认一个平台时加
    `-f os=windows-2025` 或 `-f os=macos-26`。同一提交已有相应验证时沿用回执。

  建议把三平台的 `fmt + clippy (<os>)`、`build + test (<os>)` 与
  `cross-target clippy + android face` 设为 required checks。
- **`ui.yml`** — 前端门禁：`pnpm run build`（tsc + vite build）、vitest、Playwright；推送 `dev` 或 `polaris-main`、目标为 `polaris-main` 的 PR、进入合并队列时触发。
- **`release-risk.yml`** — 发布风险门：目标为 `polaris-main` 的 PR、进入合并队列或推送 `polaris-main` 时触发，在 job 内按改动路径分类，
  只对受影响的面调用 `package.yml` 和 `android.yml`。常规桌面与 Android 风险检查使用轻量构型，安装包 / APK 不上传、不可分发。
  手动风险检查比较所选分支与 `polaris-main` 的差异，可独立于打包运行。定位桌面打包问题时，可以用 Package 的 `platform` 选择目标平台。
  CI、Package 和 Release Risk 可在同一提交上并行运行。
  需要受控 Core 生命周期回执时，使用直接手动触发的 CI。
  需要保留手动运行时传 `preserve_run`。
- **`package.yml`** — 发布工程：Linux / Windows / macOS arm64 / macOS x64 分别获取资源、运行 `tauri build` 并校验产物。
  触发 = tag（`v*`）/ 手动 / 被 `release-risk.yml` 调用；内置的 `ci` gate 只在 tag 与 `polaris-main` 上运行。发行构型用于构建可分发安装包；风险门轻量构型只验证打包链。tag 发布时建草稿 release、
  上传桌面资产，再调用 `android.yml` 上传签名 APK。全量对账后按标签决定是否保留草稿验收。
- **`android.yml`** — 只被调用或手动触发：构建 release-profile APK 并做产物级检查；发布调用时产出三份正式签名 APK。

iOS / iPadOS 的 App、PacketTunnel 和 Libbox 组件均由本机 Mac 构建。设备与模拟器的构建及签名入口见 [iOS 源码构建](ios-source-build.md)。

## Windows 安装器与 WebView2

Tauri 2 依赖 WebView2 Runtime。Windows 只发布一个 **`Polaris_<版本>_x64-win-setup.exe`**，使用
`tauri.conf.json` 的 `downloadBootstrapper`：普通 Win10/11 通常已预装，缺失时安装器联网获取微软
Runtime。Polaris 不内嵌、不镜像 WebView2 Runtime，也不维护第二套 Windows 安装包。

精简版 / LTSC 或便携版用户若缺少 Runtime，需要先从微软官方下载并安装
[Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/)。设备若完全
离线，也无法下载 Polaris 或获取订阅，因此发行链不再为该场景维护第二套安装包与校验工作流。

命名不是随意的：更新器（`crates/updater/src/github.rs`）Windows 侧**按运行形态分成两条互不相交的
选包规则**：

| 运行形态 | 选包判据 | 命中 |
|---|---|---|
| 安装态（NSIS 装的） | `Polaris_` 前缀 + `_x64-win-setup.exe` 后缀 | `Polaris_<版本>_x64-win-setup.exe` |
| 便携（解压 zip 跑的） | `Polaris_` 前缀 + `_x64-win-Portable.zip` 后缀 | `Polaris_<版本>_x64-win-Portable.zip` |

便携版通过 `polaris.exe` 同目录的 `portable.marker` 识别。打包时会校验此文件，请勿删除。

**更新便携版**：下载匹配的 ZIP 后，在更新卡片中选择「退出并打开文件夹」。应用会断开连接、停止内核并打开压缩包和程序目录；无法停止内核或打开文件时，应用不会退出。退出后，将 ZIP 中的全部文件解压到程序目录并覆盖，再重新启动。不要在应用仍运行时覆盖文件，也不要用安装版的 EXE 更新便携版。

## 随包内核与提权助手

桌面正式包使用本版本选定的 sing-box-polaris 内核。Linux、Windows 的 Cronet 库与内核同包；macOS 使用静态输入。打包阶段先冻结实际 helper（Windows 还含 cleaner）字节，再生成 `core-manifest.json` 并作为 App 编译输入；最终包装必须与这份输入逐字节一致。正式版不接受用户上传内核或环境变量指定的替代内核。

TUN 首次使用或选定内容身份改变时，经管理员授权事务安装本版本配套内核。助手按 CoreID 存放不可变版本，启动请求只携带 CoreID，不上传文件。兼容的较新助手可保留；安装另一版本内核不会主动停止其他用户的活跃核。旧助手仍占用受管核或无法证明空槽时，升级会延期，不能把观察快照当作停止授权。

助手只保留当前登记的内核以及所有仍持有原生租约的版本；其余版本需要时由 App 随包内核离线恢复。旧平铺核和用户目录遗留缓存只在未使用且观察完整时退役；无法确认时保留。公开发布及旧资产删除另按实际消费验收后的活跃引用迁移执行。

应用自更新保留发行时冻结的 helper/core 字节。macOS 对暂存与最终应用包校验签名，不做深度重签；macOS、AppImage 在目标旁暂存候选并串行替换，失败恢复本次操作前的原文件，恢复未完成时保留准确事务目录。失败不删除已下载安装件。
