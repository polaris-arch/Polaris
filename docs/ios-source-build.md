# iOS 源码构建（ARM64，自行签名）

iOS 和 iPadOS 在本机 Mac 从源码构建并自行签名。GitHub Actions 对 iOS 只运行代码检查。GitHub Releases 不分发 IPA。

在 Mac 上准备 [Rust 工具链](../rust-toolchain.toml)、设备目标 `aarch64-apple-ios`、Node.js 26 和 [前端配置](../ui/package.json) 指定的 pnpm。Go 和 SagerNet gomobile/gobind 的版本见[移动端构建配置](../scripts/mobile-core/source-contract.json)。Xcode 须高于 27.1，脚本记录实际使用的 Xcode 版本、构建号和 iOS／模拟器 SDK。完整依赖与校验规则见[移动内核构建说明](../scripts/mobile-core/README.md)。

`--source` 指向配置所指定的 [sing-box-polaris](https://github.com/polaris-arch/sing-box-polaris) 源码检出目录，而非 Polaris App 仓库。

构建前还须运行 `node scripts/fetch-protoc.mjs`，将输出的 `bin` 目录加入当前 shell 的 PATH，并核对 `protoc --version`（当前 `libprotoc 36.2`）。本地脚本不自动修改 PATH；Rust 的 `singbox-grpc` 构建需要该工具。仅在修改 `project.yml` 后重新生成工程时需要 XcodeGen。

在 Polaris 仓库根目录：

```sh
rustup target add aarch64-apple-ios
pnpm --dir ui install --frozen-lockfile
pnpm --dir ui run build:ios
node scripts/mobile-core/build-apple-app.mjs \
  --source "$CORE_SOURCE" \
  --go "$GO_BIN" --gomobile "$GOMOBILE_BIN" --gobind "$GOBIND_BIN" \
  --work "$APPLE_WORK" --cache "$APPLE_CACHE"
```

将命令中的变量设为实际路径。脚本沿用 `xcode-select` 选中的 Xcode，已有 `DEVELOPER_DIR` 时沿用该设置。工作目录和缓存目录须可写并位于同一文件系统。脚本会生成或核验共享组件，再构建 App 和 PacketTunnel。传入 `--signing-team` 可选择签名团队，默认仅编译和链接。

App、PacketTunnel 和共享 Libbox 组件的最低版本均为 iOS 18.5。支持 ARM64 真机与 ARM64 模拟器，默认构建真机目标。检查模拟器链接时先运行 `rustup target add aarch64-apple-ios-sim`，改用 `pnpm --dir ui run build:ios-sim`，再给构建命令加上 `--simulator`。真机与模拟器各用一个空的 `--work` 目录，二者可共用 `--cache`。

这两个前端命令仍运行同一套检查和构建，只针对实际 iOS 目标清理并重建 `ui/dist`，不输出 iOS 用不到的桌面托盘页面。普通 `pnpm --dir ui build` 仍保留所有 Web 入口。正式归档继续使用已准备的前端产物，Xcode 验证阶段不会重新构建前端。

| 设备 | 系统标签栏与原生导航 |
| --- | --- |
| iPhone Duo（含模拟器） | iOS 27.1 及以上 |
| 其他 iOS/iPadOS 设备 | iOS/iPadOS 27.0 及以上 |

低于原生导航门槛时使用 Web 导航。[Apple 确认 iPhone Duo 首发运行 iOS 27.1](https://developer.apple.com/news/?id=rfb1rooi)。Xcode 的 `iPhone Duo.simdevicetype/Contents/Resources/profile.plist` 也将该机型（`iPhone19,4`）的最低模拟器运行时标为 `27.1`。原生导航统一用系统版本检查，Duo 的垂直按钮布局 API 单独检查 iOS 27.1 可用性。

真机安装需要具备 Network Extension 能力的 Apple Developer Program 账号、与分发方式相符的描述文件，以及开发签名所需的已注册设备。正式版与 TestFlight 使用 `com.polarisarch.polaris`，调试使用 `com.polarisarch.polaris.debug`。在同一配置内，主 App、PacketTunnel 和 QuickControls 使用同一 Team 和 `group.<主 App 的 Bundle ID>`。两个扩展的 ID 分别追加 `.PacketTunnel` 和 `.QuickControls`。修改 `src-tauri/gen/apple/project.yml` 后，在该目录运行 `xcodegen generate` 并核对三个目标。`--signing-team` 只选择 Team，不会生成描述文件。不要提交证书、描述文件或构建产物。更换标识时按[移动端配置迁移](build-and-package.md#移动端配置迁移)导出和导入。

通过 Tauri CLI 调试时，使用项目固定版本的 CLI，运行 `tauri ios dev --config '{"identifier":"com.polarisarch.polaris.debug"}'`，让 CLI 启动与 Xcode debug 产物相同的标识。运行 `tauri ios build --debug` 时传入同一覆盖配置。
