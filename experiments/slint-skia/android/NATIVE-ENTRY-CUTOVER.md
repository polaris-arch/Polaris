# 正式 Android 入场的最短替换路径

这里只记录产品源码契约，不是可运行的替代宿主。当前正式入口仍是
`:app` 的 `.MainActivity → TauriActivity/WryActivity`；普通和 TV
共享同一个 launcher。实验目录的 `FoldProbeActivity` 和
`polaris_slint_android_probe` 不参与正式 App。

## 哪个线程拥有哪一段

| 层 | 当前正式接点 | 切换时必须保留的事实 |
| --- | --- | --- |
| Android Application 主线程 | `PolarisApplication.onCreate` → Android 准入、`BundledRules.prepare`、`PolarisTls.initPlatformVerifier`、`AndroidUiProcessBootstrap.publish` | Kotlin 先加载 `polaris_lib`，JNI 名字分别在 `android_tls.rs`、`android_ui_bootstrap.rs`。TLS 在 Rust HTTP client 构造前同步就绪；配置根回执只是证据，不能让运行时自行试用别的目录。正式私有根和已装版本一致：`Context.dataDir/polaris`。 |
| libbox 与 Helper | Application 启动 `polaris-libbox-setup`；服务按需调用同一个 `PolarisApplication.ensureSetup`。Rust `AppRuntime::new` 组装既有 `HelperRuntime`、`MeshRuntime` 和网络对象。 | 当前 `libbox.aar` 与正式 Rust so 是不同库；`BoxService` 仍拥有 libbox、TUN 和连接结账。不要等 UI 创建才建立系统层，也不要启动桌面 helper 或构造第二个应用运行时。 |
| 正式 Rust 入口 | `WryLifecycleObserver` 的进程 `ON_CREATE` → `Rust.onFirstActivityCreate` → `lib.rs::run`；`android_product_init::claim` 在 Builder 前，真实 `app.manage(app_runtime)` 回执在调度前。 | 切换后的新入口负责同一进程只装配、发布一次，不可并列保留 Wry 的首启动。Activity 重建只重新绑定窗口。配置路径、TLS、libbox、AppRuntime 发布、Slint 窗口就绪互不替代。 |
| Kotlin 主 Looper → Rust 执行层 | `PolarisVpnPlugin.start / systemStartStatus` 的既有 `AndroidLifecycleSink`；`VpnBridge` 以 `Handler(Looper.getMainLooper())` 投递；Rust 的 `handle::events` 注册唯一 Tauri Channel。 | 原生传输接入同一进程事件账本。保留确切 runId/birthNonce、旧回执丢弃、终态确认、分流保存与重新查询次序。当前 Rust 效果仍借 `PluginHandle<Wry>` / `AppHandle.try_state::<AppRuntime>()`；先把这些真实宿主依赖替换成能借到已发布运行时的适配器。JNI 局部引用不可转交其他线程；Slint 更新须回其 UI loop。 |
| libbox 就绪提示 | `tlsFingerprintCapabilities` 的既有 worker → `PolarisApplication.readLoadedLibbox` → 同一 `ensureSetup`、`LibboxReadyHost` 与 Application 的 `nativeLibraryDir/libbox.so`。当前 `MainActivity` 只在 `runOnUiThread` 发原刷新提示。 | 这是重查提示，不是 VPN 许可、首次连接、TLS 已正确加载或 Runtime 已就绪的证明。已有 libbox、setup 失败或没有窗口时保持原行为，不另开启动腿。 |

## 已接好的进程借用入口

正式 Rust 入口在 `app.manage(app_runtime)` 成功后，随原初始化许可发布一个
同步借用函数，不存第二个 Runtime、Arc 或 Activity/AppHandle。旧
`FollowSystemAndInvalidate` 已用 `android_product_init::with_published_runtime`
借到同一 owner，再向既有执行器提交原接管任务。发布前或本次装配失败不能借用；
临时引用不能跨出调用，Activity 重建也无需重新注册。后续正式 NativeActivity
可复用这个入口，不能另立 owner 或用 UI 就绪覆盖 Runtime 发布结果。

## 已脱离 Tauri 的 Kotlin 服务回执

正式 `BoxService`、系统起核和当前 UI 共用 `VpnBridge.kt` 的同一个
起停结账 owner。服务只交回精确 attempt 的类型化回执；旧
`PolarisVpnPlugin` 仍是其当前命令适配器，并按原字段同步翻成 IPC 回包。
排序不变：在原锁内摘下 pending 回执、在原锁外投递，成功回执送达失败
时仍由原 attempt 走关闭，不改授权、起核、停核或取消行为。迁移屏障也只
提供原状态观察，`processNonce` 与可空字段仍由现有插件逐项封包。
此处没有注册任何新入口，也没有为新宿主另开一个服务状态机。

`reserveMainStart` 和 `start` 的 runId 文本规则、`start` 的可空 claim 文本规则
由同一纯 Kotlin 入口提供。它只判定原有字段形状，不产生准入凭证、不改写任何字节。
旧适配器保留原有检查顺序和错误；配置摘要、授权检查、票据及前台服务仍由原路径负责。

## 正式窗口的折叠观察状态

现有 `MainActivity` 的 WindowInfoTracker、显示变化以及 WebView 发布都使用
`FoldViewport.kt` 中同一个 Activity 级 owner。它只保管当前窗口坐标系的 tracker
观察和最近已发布窗口：旋转/分屏后不复用过期折痕；更换渲染目标只重置发布标记，
保留仍属于同一窗口的观察。180° 改向在边界与 Insets 没变时也能触发重报。
注册时机、主线程、Insets 和侧栏选择不变；只有旧适配器负责 WebView 发布。

## 正式 UI 的四路入场

1. **普通/TV 启动**：清单由一个 `.MainActivity` 的
   `MAIN + LAUNCHER / LEANBACK_LAUNCHER` 提供，保留 `singleTask`。复用
   `PolarisUiIntents.isPlainLauncherReentry` 识别只唤回窗口、不带数据、
   MIME、剪贴项、selector 或附加字段的重入。
2. **快捷连接**：磁贴和小组件的 UI 回退由 `QuickControls.openApp`
   送到 `PolarisUiIntents.launcher`；仅用户要求连接时才附加现有同进程 token。
   正式 Activity 先验 token，再交原 `QuickConnectHandoff` 仅向当前 renderer
   交一次；`savedInstanceState != null` 的重建不会重放旧启动 Intent。
3. **常驻/重连通知唤回**：`ServiceNotification` 和 `BoxService` 走同一个
   `PolarisUiIntents.foreground` 显式组件，无 connect extra，不启动 Core。
   保留现有 `REORDER_TO_FRONT`、请求码与各自的 PendingIntent flags。
4. **事件通知**：`BoxService.sendNotification` 有非空 openURL 才建立显式
   `notificationView`，保留 `ACTION_VIEW`、URI 与 flags。当前热重入不吃掉
   这些 Intent，仍转交 Tauri/Wry；冷启动和热重入的底层 Tao 有接收点。
   未发现 Polaris UI 对这些 URI 的专门接收契约，不能将底层接收写成业务验收。

正式切换时，清单的唯一新 Activity 与工厂的显式组件要在同一变更中一致，
并在同一宿主保留普通唤回、快捷一次性和事件载荷。历史已投递通知可能仍含旧组件：
不假定升级后自动迁移或失效，需用合并 Manifest 和覆盖升级的设备实测旧通知、
重发的新通知以及冷/热 URI；本轮没有改变组件名、创建别名或增加启动入口。

## Activity 恢复的框架动作与正式 ABI 阻断

- 现有 `MainActivity.onResume` 仍先让同一个 `NativeApkInstallPermissionHost`
  完成回前台观察，再按原顺序重报 Insets/渲染，重申系统栏，检查隐私盖板；
  `onPause` 仍先通知原权限 owner。权限结果、窗口身份和结果一次性均不迁移。
  系统栏的真实 Framework 调用由 `AndroidUiEnvironment.applySystemBarAppearance`
  执行，恢复、配置变化、主题报告已共用；没有已知主题时仍不写，状态栏和
  导航栏图标仍取同一明暗值。不引入后台/第二窗口拥有的回调或主题状态。
- 旧 `WryLifecycleObserver` 的 `Rust.onFirstActivityCreate` 是现在唯一调用
  `src-tauri/src/lib.rs::run` 的进程入口；`android_product_init::claim` 仍只由
  这个真实装配点调用。不能从 Kotlin 的 resume/pause、实验 `android_main`
  或额外 JNI 调用启动一个 Runtime。
- 正式 `RustPlugin.kt` 仍按既有 ABI/profile 选择首个已暂存 so。每个实际执行的
  `BuildTask.kt::assemble` 都在对应 ABI 的暂存库上只调一次 NDK `llvm-nm -D --defined-only --extern-only --format=posix`，
  通过 `AndroidProductLibrary` 检查这一个 `libpolaris_lib.so` 同时导出旧
  `Java_app_tauri_plugin_PluginManager_handlePluginResponse`、WryActivity 实际调用的
  `Java_com_polaris2_app_Rust_{onCreate,onFirstActivityCreate,onFirstActivityCreateWry}`
  和下面两个早期 Application JNI。六项都必须恰好是全局已定义的代码符号（`T`），
  同名数据、弱符号或静态表里的记录不算。仅有 CLI marker 与两个 Application JNI，
  但缺实际 attach、产品启动或 WebView 启动导出的库不能交给 Gradle 合并；
  即使六个旧符号齐全，含有精确定义的 `ANativeActivity_onCreate` 导出也拒绝，
  避免旧构建接收混合入口库。首个 ABI 直接核对已暂存库；其余 ABI 仍只调用一次
  `tauri android android-studio-script`，成功返回后再核对这次暂存的库。依据
  [Tauri CLI 2.13.0](https://github.com/tauri-apps/tauri/blob/9379ff12ec0d87b969bb3e845acc5e34f19f5b31/crates/tauri-cli/src/mobile/android/android_studio_script.rs#L123-L166)
  锁定的 [cargo-mobile2 0.23.0](https://github.com/tauri-apps/cargo-mobile2/blob/35b154a1082f0b7c14045dae05db2f8d73acde28/src/android/target.rs#L280-L336)，
  producer 在返回成功前完成本 ABI 的暂存；Windows 权限受限时可能是普通文件而非符号链接。
  这不是正式多 ABI 产物验收，也不承诺并发 Gradle 进程隔离。在同一个正式切换中替换这两条旧
  构建路由，再由 `NativeActivity` 从同一 `polaris_lib` 调用
  `ANativeActivity_onCreate`（android-activity glue）进入唯一 Rust `android_main`。
  `PolarisApplication.onCreate` 早期两个原 JNI
  `PolarisTls.initPlatformVerifier`、`AndroidUiProcessBootstrap.registerConfigRoot`
  必须继续从该产品库解析；窗口就绪不能替代它们或发布回执。实际 ABI 符号和
  合并 Manifest 核对留给正式构建，当前只验源码，不接入口或改默认清单。

正式源码/链接互斥的取材点：

- 根 `Cargo.lock`/产品 `src-tauri/Cargo.toml` 没有 `android-activity`；
  `ndk-context` 和 vendored NDK 的 extern 声明不等于 NativeActivity 导出。
  Slint 的 `backend-android-activity-06` 在独立实验 crate 里，不会进入正式库。
- 旧 `lib.rs::run` 挂的 `tauri::mobile_entry_point` 通过 vendored
  `tauri::android_binding!`/Tao JNI 接收 `Rust.onCreate`、`onFirstActivityCreate`；
  旧 attach 已调用 `ndk_context::initialize_android_context`，不能让两个宿主都 attach。
  两个 Application JNI 则独立于 Activity 入口，不是互斥的换壳开关。
- 正式切换必须在同一变更内替换旧 attach、唯一运行时发布点和正式 ABI 构建路由；
  新宿主单独验证 Application 的两个 JNI 仍定义，NativeActivity glue 唯一且只接一个
  `android_main`，旧 Wry 入口不再可调。ELF 导出不能证明 `android_main` 的链接、
  线程归属或实际发布，需补多 ABI 链接与合并清单/冷启动测试，无需再加独立 probe。

## 两步替代正式入口

1. 先保留官方清单，在同一个 Rust 进程组装点收口真实 profile、单一 AppRuntime、
   执行器和 Android 事件/命令适配器。系统侧仍由既有 Kotlin owner 执行。
   接线测试断言任何读回调不认领运行时，完全丢失 Activity 后系统回执仍不改绑，
   且受控重建只重挂 UI 订阅。先有正式消费者，再增加一条传输；不靠独立探针过门。
2. 再一次性替换官方 `:app` 的入口及链接方案：`src-tauri/Cargo.toml` 当前
   `polaris_lib` 是 cdylib，`gen/android/app/build.gradle.kts` 的 `id("rust")`
   和 `buildSrc/.../{RustPlugin,BuildTask}.kt` 仍属旧构建方案。新的正式库须同时
   提供 Application 早期 JNI 和 Slint `android_main` 所需的 NativeActivity 入口，
   不借第二个入口 so、第二个 AppRuntime 或运行时 fallback。保留同一产品包身份与
   系统组件；随后再由打包阶段核对合并 Manifest、ELF/ABI/JNI，真机分别验冷启动、
   Activity 重建、后台服务和权限回执。源码报告不能替代这些产物与运行证据。


## 当前正式构建图和窗口偏好归属

- 应用 ID 是 `com.polarisarch.polaris`，Kotlin namespace 是 `com.polaris2.app`，
  现有 `minSdk` 已是 26。这三个量和 Activity 类名不是同一个标识。
- `scripts/build-android-apk.mjs` 现在先由现有 Tauri CLI 启动 Android 构建。
  `RustPlugin.kt` 按 ABI/构建类型把 `merge*JniLibFolders` 绑定到 `BuildTask.kt`，
  每个实际构建目标的库路径都是 `src/main/jniLibs/<abi>/libpolaris_lib.so`。
  `BuildTask` 复用首个 so 前核对旧宿主及早期 Application JNI；其余目标在同一 CLI 成功
  暂存后、Gradle 合并前执行同一个核对。这个旧校验不能提前删：需要在实际替换
  构建图时，与同一正式 so 的 NativeActivity 入口及现有 Application TLS/根路径 JNI
  检查一起切换，而不是为探针再开一个构建链。
- 设置的屏幕方向命令现在只依赖 `ScreenOrientationHost`。正式 Activity 启动、
  Configuration 变化与多窗口回调沿用 `AndroidWindowOrientation` 的同一策略，
  使用既有 `appearancePreferences`。正式 `MainActivity` 现在通过
  `AndroidAppearancePreferences.open(this)` 访问该文件，不复制或回退到第二份数据。
  [Android 框架实现](https://android.googlesource.com/platform/frameworks/base/+/a3894f99a570/core/java/android/app/Activity.java)
  中 `getPreferences` 根据 `getLocalClassName` 取名，包名不匹配时保留完整类名。
  现有 release `com.polarisarch.polaris`、debug `com.polarisarch.polaris.debug`
  和所有 ABI flavors 的旧文件名都是 `com.polaris2.app.MainActivity`，
  各安装仍在自己的私有数据域，不能混读。新 Activity 应在同一存储域复用此 provider，
  不以新类名创建文件。打包阶段仍复核合并 Manifest，本次未切换组件或迁移偏好数据。
