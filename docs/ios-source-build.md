# iOS 源码构建（ARM64，自行签名）

iOS 和 iPadOS 在本机 Mac 从源码构建并自行签名。GitHub Actions 对 iOS 只运行代码检查。GitHub Releases 不分发 IPA。

在 Mac 上准备 [Rust 工具链](../rust-toolchain.toml)、设备目标 `aarch64-apple-ios` 和 Node.js 26。Go 和 SagerNet gomobile/gobind 的版本见[移动端构建配置](../scripts/mobile-core/source-contract.json)。Xcode 须高于 27.1，脚本记录实际使用的 Xcode 版本、构建号和 iOS／模拟器 SDK。完整依赖与校验规则见[移动内核构建说明](../scripts/mobile-core/README.md)。

`--source` 指向配置所指定的 [sing-box-polaris](https://github.com/polaris-arch/sing-box-polaris) 源码检出目录，而非 Polaris App 仓库。

构建前还须运行 `node scripts/fetch-protoc.mjs`，将输出的 `bin` 目录加入当前 shell 的 PATH，并核对 `protoc --version`（当前 `libprotoc 37.1`）。本地脚本不自动修改 PATH；Rust 的 `singbox-grpc` 构建需要该工具。仅在修改 `project.yml` 后重新生成工程时需要 XcodeGen。

离线构建还需准备锁定版本的 Cargo 依赖、Go 模块和 Skia 预编译库。核对 Skia 版本、目标三元组和启用的特性后，将 `SKIA_BINARIES_URL` 指向经过校验的本地压缩包，例如 `file:///path/to/skia-binaries.tar.gz`。ARM64 模拟器与真机使用不同的 Skia 库。

在 Polaris 仓库根目录运行以下命令。

```sh
rustup target add aarch64-apple-ios
node scripts/mobile-core/build-apple-app.mjs \
  --source "$CORE_SOURCE" \
  --go "$GO_BIN" --gomobile "$GOMOBILE_BIN" --gobind "$GOBIND_BIN" \
  --work "$APPLE_WORK" --cache "$APPLE_CACHE"
```

将命令中的变量设为实际路径。脚本沿用 `xcode-select` 选中的 Xcode，已有 `DEVELOPER_DIR` 时沿用该设置。工作目录和缓存目录须可写并位于同一文件系统。脚本会生成或核验共享组件，再构建 App、PacketTunnel 和 QuickControls。脚本默认关闭代码签名并生成 `.xcarchive`，其中包含主程序和两个扩展。完整执行时，脚本还会在本地生成 `*-app-link-probe.ipa` 供检查链接输入和包内容，并将结果写入 `app-carrier.json`。该文件名中的 `.ipa` 不代表已签名或可安装。

真机目标可用 `--signing-team` 指定团队。模拟器构建不接受此参数。安装和验证 VPN 权限需要匹配的签名及真机。

App、PacketTunnel 和共享 Libbox 组件的最低版本均为 iOS 18.5。支持 ARM64 真机与 ARM64 模拟器，默认构建真机目标。检查模拟器链接时先运行 `rustup target add aarch64-apple-ios-sim`，再给构建命令加上 `--simulator`。真机与模拟器各用一个空的 `--work` 目录，二者可共用 `--cache`。

主 App 由 [UIKit 场景](../app/mobile/apple/polaris_iOS/PolarisSceneDelegate.swift) 启动，通过 [Slint 和 Skia](../ui/slint/README.md) 绘制应用页面。普通竖屏使用 UIKit 标签栏。iOS/iPadOS 27.0 起可使用新版系统导航，Duo 的垂直按钮布局另外检查 iOS 27.1 API。

真机安装需要具备 Network Extension 能力的 Apple Developer Program 账号、与分发方式相符的描述文件，以及开发签名所需的已注册设备。正式版与 TestFlight 使用 `com.polarisarch.polaris`。Xcode 工程为 Debug 保留独立标识 `com.polarisarch.polaris.debug`。在同一配置内，主 App、PacketTunnel 和 QuickControls 使用同一 Team 和 `group.<主 App 的 Bundle ID>`。两个扩展的 ID 分别追加 `.PacketTunnel` 和 `.QuickControls`。修改 `app/mobile/apple/project.yml` 后，在该目录运行 `xcodegen generate` 并核对三个目标。`--signing-team` 只选择 Team，不会生成描述文件。不要提交证书、描述文件或构建产物。更换标识时按[移动端配置迁移](build-and-package.md#移动端配置迁移)导出和导入。

生产器默认使用 Release 配置与正式标识。真机开发验收可在同一命令后添加 `--development`、`--signing-team` 及三个本机描述文件 UUID：

```sh
  --development --signing-team "$APPLE_TEAM" \
  --development-app-profile "$APP_PROFILE_UUID" \
  --development-tunnel-profile "$TUNNEL_PROFILE_UUID" \
  --development-controls-profile "$CONTROLS_PROFILE_UUID"
```

开发包沿用 Release 优化构建和原生链接核验，Bundle ID 与 App Group 取自项目现有 Debug 配置。Xcode 默认手动选择本机描述文件，并用 Apple Development 签名。三份现有描述文件由 Xcode 管理时，同时传入 `--development-local-managed`。Xcode 在本机选择已有描述文件，生产器仍检查三个签名成品嵌入的 UUID 与传入值一致。生产器核验三件承载的 Team、签名权限、嵌入描述文件及打包字节。设备须已列入这三份描述文件。
