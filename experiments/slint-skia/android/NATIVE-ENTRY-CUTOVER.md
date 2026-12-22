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
  首个产物复用路径确切为 `src/main/jniLibs/<abi>/libpolaris_lib.so`。
  `BuildTask` 复用首个 so 前用 NDK LLVM 确认旧
  `Java_app_tauri_plugin_PluginManager_handlePluginResponse`；其它目标仍调用
  `tauri android android-studio-script`。这个旧校验不能提前删：需要在实际替换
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
