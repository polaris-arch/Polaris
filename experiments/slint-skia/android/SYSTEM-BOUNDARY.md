# Android：原生 UI 与独立系统层

基线 `1964c385bdae9e1d159bddef2051531254289c12`。本目录只交付独立 UI 探针；
不合入、不启动旧 App 的系统组件，不注册 VPN/开机/磁贴/小组件/推送，
不连接产品状态源。下述“当前”指该 dev 提交的源代码，不代表这里已经迁移或真机通过。

## 目标边界

- **UI 进程入口**：`NativeActivity` 子类 → 官方 `android-activity` → Rust
  `android_main`/cdylib → Slint + Skia。同一窗口、焦点和 IME 会话由
  Slint 管理。Android 窗口桥只传真实 viewport/fold/insets，不负责配置、
  授权、内核和进程常驻。产品接线时复用共享 Rust UI model，未绑定时显示
  无产品数据；禁止用演示数据伪装服务在线。
- **独立 Kotlin 系统层**：系统 Service/Receiver/Provider 由 Android 实例化，
  依靠 Application、持久配置和系统准入，不通过 Slint、Activity、WebView
  或 UI 内存锁获得运行资格。系统入口可协作或唤起专用前台许可宿主，
  但只有 VPN owner 负责隧道和真实状态；没有授权不从后台弹系统许可。
- **打包**：重建后的产品 Gradle 模块独立维护 AndroidManifest、合规权限和
  系统资源。不要把 Kotlin 逻辑重写进 Slint，也不要在未验证更新/组件
  迁移前更改生产 Application ID、组件身份或签名。

## 基线入口与迁移不变量

源路径以下相对于 `src-tauri/gen/android/app/src/main/`；Kotlin 源均在
`java/com/polaris2/app/`。旧路径是证据，不是新 Gradle 依赖。

| 入口 | 基线证据 | 系统层所有权与需要移除的旧入口 |
|---|---|---|
| Application | Manifest `.vpn.PolarisApplication`；`vpn/PolarisApplication.kt` | `Application.onCreate` 准备环境；libbox setup 在自己的后台线程，冷启动不依赖 Activity。按权限保留 App 私有数据/配置，无 UI 自动触发连接。 |
| VPN Service | `vpn/PolarisVpnService.kt`、`BoxService.kt`、`SystemStart.kt`；Manifest `android.net.VpnService`、`BIND_VPN_SERVICE`、前台服务类型及权限 | Service/BoxService 独占工作生命周期、Tun fd、libbox 和真实状态；处理 `onStartCommand`、通知期限、`onRevoke`、停止/清退。UI 不存活也可运行；用户断开、吊销和省电限制不可变成 UI 自动重试。 |
| 开机 | `vpn/BootReceiver.kt`；Manifest 系统 `BOOT_COMPLETED`，非导出、`RECEIVE_BOOT_COMPLETED` | Receiver 检查动作、开机设置、已有授权及持久配置准入；合规则交给 Service 异步起核。未授权/未准入不打开任何 Activity。不把启动 receiver 误迁成 launcher 的副作用。 |
| QS Tile | `vpn/QuickTile.kt`、`QuickControls.kt`；Manifest `BIND_QUICK_SETTINGS_TILE` | TileService 通过 QuickControls 观察 Service 并发起明确用户动作；后台和 UI 冷/无窗口时已授权的启停不依赖 NativeActivity。当前未授权 fallback 会开旧 MainActivity；改为仅前台打开专用权限入口。 |
| 两种 App Widget | `vpn/QuickWidget.kt` 中 `QuickWidgetSmall`、`QuickWidgetMedium`、`QuickConnectActivity`；Manifest 对应两组 provider XML/非导出 receiver 和非导出 NoDisplay activity | Widget/RemoteViews 用 QuickControls 的独立工作线程生成已确认状态；PendingIntent/NoDisplay 路径保持权限和用户动作边界。未授权时使用许可宿主；不要从 Widget 启动完整 Slint/初始化 WebView，不增加后台授权。 |
| Permission Host | `vpn/PolarisVpnPlugin.kt` 的 VPN 授权和取消、`MainActivity.kt` 的 Wi-Fi/局域网 launcher、`vpn/NativeApkInstallPermissionHost.kt` 的 APK 设置回执 | 拆成独立非导出 Kotlin 前台许可宿主，分别处理 VPN consent、按需 Wi-Fi/局域网和现有 APK 安装许可，通知授权按适用 SDK 和用户动作接线。先检查是否已授权；拒绝、取消、旋转只完成对应请求，授权回执本身不启动内核。不能把旧 plugin Invoke 和 AppCompat Activity 当成新宿主的生命周期控制器。 |
| Notification | `vpn/ServiceNotification.kt`；Manifest `POST_NOTIFICATIONS`，Service 有 FGS 要求 | Kotlin Service 管频道、前台通知/状态线程和停止；点击通知的旧 Activity 路由改为新的中性 launch intent。未授权通知的可见性与服务上报不是同一个状态，按目标 SDK 分别验收。 |
| 远程 Push | 此基线的 app manifest/源码没有远程消息 service/receiver 或 Firebase Messaging 接线；已有是本地/FGS 通知 | 本次不新增空 service，不申请供应商权限，不模拟通知已经有推送。将来如确有产品协议，再单独实现 Kotlin 消息 worker，确保没有 UI 时仍可路由，后台消息不能绕过 VPN 许可。 |

补充的旧路径耦合：`QuickControls.openApp` 和通知点击直接引用旧
`MainActivity`；新系统层必须收敛成明确用途的中性 launch/consent
intent。不要把旧 Activity 类保留作隐形转发器。独立的
`PolarisBackupAgent`/FileProvider、更新 prompt 及包可见性另列生产退休核对，
本探针不变更对应能力或权限。

### APK 授权回执的 NativeActivity 接线

正式 Android 源目录中的 `vpn/NativeApkInstallPermissionHost.kt` 复用
`ApkInstallPermissionOwner`，不依赖 Tauri 或 AndroidX ActivityResult。
新宿主创建时传入保存状态和当前有效窗口判据，转发 `onResume`、`onPause`、
`onSaveInstanceState`、`onDestroy` 和 `onActivityResult`；后者只消费本边界保留的
`0x4000..0x7fff`，其他结果继续原有分发。旧权限等待不会恢复到新 Activity；
授权回包仍只回读系统权限，不能启动安装器。正式 MainActivity 现通过
Android Framework 回传 APK 设置结果；APK 不再占 Tauri 通用结果槽。现行安装器和权限
声明未改，VPN、备份、Wi-Fi 等结果仍走各自原通道。正式 NativeActivity 和独立折叠探针
都还没有开放更新入口；不能把 MainActivity 的接线证据计作 NativeActivity 迁移完成。

### 正式 Android 宿主的配置与进程归属

当前 `:app` 只声明 `MainActivity → TauriActivity/WryActivity`（普通与 TV 共用）。
`PolarisApplication.onCreate` 在 Activity 之前负责系统准入、内置规则准备、同步 TLS
初始化和 libbox 准备；`PolarisTls` 加载正式的 `polaris_lib`，不依赖独立折叠探针的 so。
随后 Rust `src-tauri/src/lib.rs::run` 注册 Android bridge，`setup` 按
`PathPlugin.getConfigDir → Context.dataDir → polaris` 解析旧配置根，先注入
`core_paths`，再构造并登记唯一 `AppRuntime`，之后启动进程调度器。Kotlin 系统启动、
冷启动准入标记和恢复提示现共享 `AndroidRuntimePaths.configRoot`；这是路径投影，
不读写文件或建立第二份配置。不把 `filesDir`、外部路径或 CWD 当成正式原生入口的回退。
TLS 初始化完成后，同一个正式 `Application` 经 `AndroidUiProcessBootstrap` 将该
绝对路径作为只读回执登记到同一 Rust 库。旧 Rust 入口只比较已选根与回执并记结果，
不存在或不一致不会让旧入口改目录，也不构成新入口的运行时授权。

正式 `run` 先检查 Kotlin Application 已安装 TLS 注入，再在建立 Builder / 注册桥之前
领取进程内唯一初始化许可。实际 `app.manage(app_runtime)` 成功后才消耗该许可发布
运行时装配回执，再启动现有调度器；这是 AppRuntime 发布，不是窗口就绪或 VPN 授权。
`WryLifecycleObserver` 是 `ProcessLifecycleOwner` 下的单例，不是 Activity 的
`ON_CREATE`。Activity 重建只重新接收 Activity 生命周期；同进程中止的装配不会重试
并重复注册可能已经生效的桥。新进程重启时重新申请，许可不落盘，也不改变原目录选择。
它没有接入独立探针或新 NativeActivity，也不增加新的 JNI、命令或事件入口。

正式 NativeActivity 要么沿用同一进程 owner，要么在旧入口下线时原位替代它。每个
Activity 只借用已有配置和状态读取契约，不得自身构建 `AppRuntime`、重复注册调度者、
再次注入不同的根，或把探针库混进正式 `:app`；`core_paths` 的 OnceLock 不是运行时
唯一性门。要验同版冷启、Activity 重建/再次进入复用同一 owner，以及未开 UI 的
Service/Boot/Tile/Widget 仍归原系统层。首次真实入口还要确认合并的 manifest/配置、
Rust/Slint ELF 与 JNI、以及同一既有 Android bridge/store 的注入；源码门不替代产物验收。

`python3 experiments/slint-skia/android/tools/check-official-host.py --negative-tests`
固定当前单入口合同，拒绝加一条 native launcher、第二个运行时构造点、配置根偏移和系统
组件变更。它只检查已入库源路径，当前通过表示旧单入口尚未被破坏，不表示 Slint 已取得
正式所有权。

### 切换正式入口前的三组代码

1. **进程装配与查询分发。** 当前 `lib.rs::run` 的 Tauri `setup` 是唯一正式构造点；
   它在 `app.manage(app_runtime)` 前注入配置根、规则准备和错误事件接收方，
   在发布后接订阅、规则资源和周期测速调度器。`config_get`、`proxy_get_status`
   与现有 Slint 桌面读取现在都通过借用同一 `AppRuntime` 的 `UiReadDispatch`，
   不再分别注入 config/proxy。原有配置维护和状态刷新不变；这不是无副作用 API。
   下一步将这段一次性装配与窗口拆开，在同一 Android 私有目录、TLS 就绪的前提下，
   由唯一进程 owner 发布它，随后挂同一组运行期任务。Activity 只持可释放的借用，
   不得根据路径回执、进后台或重建再次构造和调度。`core_paths` 仍仅是路径登记。
2. **系统命令与事件。** 现行 `runtime/proxy/android_bridge.rs::handle` 仍依赖
   `PluginHandle<Wry>`、Tauri IPC 的进程单一事件通道以及 `try_state::<AppRuntime>()`。
   先将 Kotlin `PolarisVpnPlugin` 中实际命令的参数、错误码、结果和执行期限切成
   同一 Rust 调度契约的宿主适配器，保留 `VpnBridge` / `BoxService` 为执行所有者。
   `systemStartStatus` 的事件挂载、runId/birthNonce 绑定、确切接管、终态去重和
   QuickControls 分流回执一起验；不得用只读阶段提示替代控制。许可与结果保持
   现有前台门，不把权限或事件回包当成新的启动许可。
3. **正式切换。** 等唯一 owner 与系统命令均被实际 native 客户端消费，再在正式
   Android `:app` 的同一进程与产品包中用 NativeActivity / `android_main` 替换
   Wry 入口。保留普通和 TV 的唯一 launcher、Application、组件及数据身份；
   不混入探针 so。源码门届时从验证旧入口改为拒绝双入口、双 owner、WebView
   生命周期依赖和第二份事件订阅。打包阶段才检查合并 Manifest 与 APK/ELF/ABI；
   真机阶段再验 Activity 重建、后台服务与各权限回执。

## 验收

1. 先无设备：独立构建入口不使用旧宿主构建脚本；APK 清单/ELF 检查核对
   API 26、ABI、Slint NativeActivity、JNI 信号和无生产权限；验证 viewport
   去重、生命周期冷/回前台和陈旧回执处理。
2. 生产系统层后续在同一目标构建验证：从未开 UI 时，BootReceiver、
   已授权 Tile/Widget、通知停机/系统 revoke 能各自处理；不授权、取消或
   stale result 不产生连接，不启动窗口；关闭/旋转 UI 不改变现有连接。
3. 真机门：物理铰链/分屏、系统 IME（含 RTL/混合内容）、TalkBack、
   回前后台、权限交互和前台通知分开记录。包构建或 headless 截图不代替
   上述真机结果。

## 本轮交付：可离线验收的 Kotlin 入口与回执

本小模块按现行证据 `1964c385bdae9e1d159bddef2051531254289c12` 实现，暂不进 APK：

- `system-boundary/.../SystemBoundary.kt` 将导航、前台许可入口和 worker 操作拆开。
  Boot/Always-on 不开窗口；通知仅接受明确的停止动作。手动、Tile/Widget 快捷、
  Boot 开关和系统 Always-on 分别由可信 owner 提供准入；既不共用一条猜测，
  也不在这里读／写任何持久配置。
- `OwnerEvidence` 保留真实进程 epoch、owner 修订、runId/birthNonce 以及
  Stopping/CleanupUnknown；这里不产生这些状态，也不维护第二套 ledger。
  停止和实时分流要求与点击时原生展示携带的 attempt 相同；旧通知不能改绑
  到当前的新 attempt。permit 只能消费一次，且必须在既有 owner 的准入临界
  区内以最新证据复验、同时认领真实操作，否则只是一个未执行的候选。
- `ConsentBoundary.kt` 只接收活跃且 resumed 的宿主来启动窗口。取消／旋转
  只留用于消解旧 OS 回调的占位，迟到/重复回调不会结束新的请求。OS 成功
  还须重新检查平台权限；返回值只是授权回执，绝不创建一个连接 permit。

下一步接线：从 `BoxService.kt:124–185`、`AndroidNativeMain.kt:3–16,53–70`
的真实 attempt/准入 owner 提供证据；由 `SystemStart` 的实际准入区别首次
手动、用户快捷、Boot 和 Always-on。QuickControls/Widget/Tile/通知 adapter
验证真实系统来源及不可变 PendingIntent，并在可信展示关联停止/分流 attempt。
权限 Activity 的可恢复结果路由需要维护原始 ticket 关联，确认窗口确实未启动
或收到系统回执才解除占位；不得从外部 Intent 补造 ticket。Android Service 继续
独占状态修改与实际工作；Rust/Slint 只消费确认过的状态，不直接运行本模块的 worker。

下面的入口直接编译和运行同一份纯 Kotlin 策略（Kotlin JVM 2.2.21、JDK 17+）：

```sh
KOTLINC=/path/to/kotlinc tools/check-system-boundary.sh
```

未接入 Android Gradle、Manifest、PermissionHost、BoxService、QuickControls
或共享 Rust UI；没有新权限、服务、系统弹窗、配置写入，也没有对真实设备的
生命周期、PendingIntent、前台服务或 VPN 准入做验收。
