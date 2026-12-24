# Android 原生界面与系统服务

正式 APK 由 `app/mobile/android` 的 Gradle 工程产出。Manifest 将手机及电视启动别名
`.MainActivity` 指到 `PolarisNativeActivity`，后者调用 `libpolaris_lib.so` 中的
`ANativeActivity_onCreate` 和 Rust `android_main`。Kotlin namespace 及 JNI 类名继续使用
`com.polaris2.app`。Gradle 声明正式安装标识 `com.polarisarch.polaris`，调试变体添加
`.debug`。正式版和调试版各使用自己原有的私有数据域。

| 操作 | 正式执行与回读 |
|---|---|
| 进程和 VPN | Application 在窗口前准备 libbox、系统准入、本地规则、TLS 与配置根，由 Rust 认领并发布唯一 AppRuntime。NativeActivity 借用该运行时，Kotlin Service 继续拥有 TUN、开机、准入与回收。 |
| 系统授权和设置 | Android Framework 结果送回各自原请求。VPN 允许后仍回读 `VpnService.prepare`，取消、拒绝或窗口销毁结清原请求，起核由 Rust 在准入仍有效时执行。局域网提示等到系统权限框结束，系统设置返回时重新读授权。 |
| 更新与文件 | 正式更新页读取发布与下载回执，验证已下载 APK，交由系统处理未知来源权限和安装；用户离开更新页或切换制品后，旧授权回执不能触发安装。备份和文件选择使用当前窗口的 SAF，应用更新器使用现行私有 FileProvider。 |
| 快捷入口和通知 | Tile、Widget 与通知使用明确的 PendingIntent。已有 VPN 授权的系统动作由 Kotlin 执行。需要授权的快捷入口将一次性操作交给当前已解锁的正式窗口。可选通知依照应用偏好与 Android 通知权限投递。 |
| 折叠、多窗口和键盘 | AndroidX WindowManager 和系统 insets 提供当前窗口的分隔、尺寸与 IME 遮挡。Rust 按当前渲染尺寸接纳坐标，再由同一 Slint 窗口布置内容。无有效窗格时等待新的窗口回执。 |

`PolarisVpnPlugin.kt` 是现役 Kotlin 命令接收者。正式 Activity 调用
`NativeSystemCommands`，JNI 使用 Rust 的现有单次回包和进程生命周期接收者。
`check-android-bridge.mjs` 对照 47 条命令和统计引擎五个主题使用的两条 libbox 流；
`check-official-host.py` 检查入口、进程归属、授权边界和运行时接线。

Gradle 通过固定 NDK 使用 Cargo 生产各 ABI 原生库，并在暂存前核 JNI 导出。
旧生成 Kotlin 路径、旧 R8 文件与旧 JNI 符号只出现在隔离或拒绝规则中，适用于复用过旧
构建目录的情况。规则和法务资源由正式 variant 暂存。发行仍以合并 Manifest、证书、
原生库 ABI/符号、R8、libbox 来源及资源字节的成品回执为准。普通交叉 `cargo check`
覆盖 Rust 类型与条件编译，链接、打包和设备行为各有自己的验收证据。

## 当前正式构建图和窗口偏好归属

- Gradle 声明正式应用 ID `com.polarisarch.polaris`，调试安装添加 `.debug`。
  Kotlin 和 JNI 使用 `com.polaris2.app`，`minSdk` 为 26，发布序号取 Gradle 的 `sourceVersionCode`。
- `scripts/build-android-apk.mjs` 选择固定 NDK 和 Gradle variant。`RustPlugin.kt` 按 ABI 和构建类型把
  `merge*JniLibFolders` 绑定到 `BuildTask.kt`。后者通过 Cargo 的产物回执取得各 ABI 的 `libpolaris_lib.so`，
  核对 NativeActivity 和 Application 的 JNI 导出后暂存到 `app/build/generated/polarisJni/<profile>/<abi>`。
  Android Studio 使用同一组 Gradle 任务。规则资源和许可文本由各 variant 的 Gradle 暂存任务装配。
- 设置的屏幕方向命令现在只依赖 `ScreenOrientationHost`。正式 Activity 启动、
  Configuration 变化与多窗口回调沿用 `AndroidWindowOrientation` 的同一策略，
  使用既有 `appearancePreferences`。`PolarisNativeActivity` 通过
  `AndroidAppearancePreferences.open(this)` 访问该文件，不复制或回退到第二份数据。
  [Android 框架实现](https://android.googlesource.com/platform/frameworks/base/+/a3894f99a570/core/java/android/app/Activity.java)
  中 `getPreferences` 根据 `getLocalClassName` 取名，包名不匹配时保留完整类名。
  现有 release `com.polarisarch.polaris`、debug `com.polarisarch.polaris.debug`
  和所有 ABI flavors 的旧文件名都是 `com.polaris2.app.MainActivity`，
  各安装在各自的私有数据域。正式 Activity 沿用同一存储域和偏好文件，
  Launcher 保留 `.MainActivity` 别名。合并 Manifest 和签名以产物检查为准。

## 验证范围

`python3 -B ui/slint/android/tools/check-official-host.py --negative-tests` 检查正式入口的进程、权限与配置接线。
`vpn-permission-owner/OwnerCases.kt` 与正式 `VpnPermissionResultOwner.kt` 合编，检查权限结果是否归还给原请求。
设备验收另看通知停机、系统撤销、冷启及回前台、分屏和多铰链、输入法与 TalkBack。
