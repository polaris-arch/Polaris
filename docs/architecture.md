# Polaris 当前架构与责任边界

这份文档描述当前分支的源码。窗口、权限、VPN 和系统菜单由各平台负责。应用界面使用 [Slint 与 Skia](../ui/slint/README.md)，业务状态统一由 Rust 的 `AppRuntime` 管理。

## 系统分层

| 平台 | 应用入口 | 系统职责 |
|---|---|---|
| Windows、macOS、Linux | [桌面宿主](../app/src/slint_host/desktop.rs) | 主实例持有租约。再次启动只唤回主窗口。三端分别对接系统菜单、托盘与通知。 |
| Android | [PolarisNativeActivity](../app/mobile/android/app/src/main/java/com/polaris2/app/PolarisNativeActivity.kt) 连接 [Rust 界面](../app/src/android_ui.rs) | Kotlin 负责权限、窗口几何、VpnService、通知与快捷入口。 |
| iOS、iPadOS | [UIKit 场景](../app/mobile/apple/polaris_iOS/PolarisSceneDelegate.swift) 连接 [Slint 绘制表面](../app/src/slint_ios.rs) | UIKit 管理导航、输入和安全区。PacketTunnel 承载隧道，QuickControls 提供快捷操作。 |

```text
Slint 页面、弹窗和面板   ← Skia 绘制，原生宿主提供窗口与输入
     │ 操作     ↑ 视图数据
     ▼          │
Rust 宿主和命令适配层    ↔ 系统权限、菜单、生命周期和平台服务
     │          ↑
     ▼          │
AppRuntime / ProxyRuntime
     │ 配置、代次、取消和运行快照
     ▼
领域模块、桌面提权助手、桌面 Core 或移动 VPN 服务
```

| 层 | 责任 | 边界 |
|---|---|---|
| `ui/slint/` | 正式界面、共享组件及交互测试 | 只持有展示与交互所需的局部状态 |
| `ui/src/` | 翻译、旗帜及契约样本 | 作为构建和测试输入，颜色与间距由 [Slint 设计系统](../ui/slint/design-system/README.md) 定义 |
| `app/src/slint_host` | 绑定页面动作并向 Slint 投影视图数据 | 复用当前运行时的业务状态和订阅 |
| `app/src/slint_extras` | 桌面托盘、更新窗和应用内 Dashboard | Core 另有独立的浏览器面板 |
| `app/src/commands` | 校验参数并委托负责模块 | 避免重复实现业务规则 |
| `app/src/runtime` | 跨模块编排、长期任务与运行事务 | 复用领域模块定义的配置和协议字段 |
| `crates/config-engine` | 将 `UserConfig` 转为 sing-box 配置 | 输入为已校验的配置 |
| `crates/system-integration` | 系统代理、DNS、路由和网卡操作 | 生命周期由应用运行时管理 |
| `crates/helper*` | 桌面特权操作 | 只执行协议定义的授权操作 |
| `crates/core-supervisor` | 进程代次、就绪和崩溃恢复 | 由宿主解释状态并展示给用户 |

## 桌面辅助窗口

Windows 和 macOS 的托盘点击打开同一张 [Slint 卡片](../ui/slint/desktop-update-window/tray.slint)。Linux 的原生菜单也能打开这张卡片。三端共用[分组和选择逻辑](../app/src/app_tray.rs)。自建、组网和各个订阅分别按首页偏好排序，每组最多显示 200 个节点。完整列表可在主窗口查看。

启动检查、托盘和设置共享[更新窗口](../app/src/slint_extras/update_popup.rs)。[应用内 Dashboard](../app/src/slint_extras/dashboard.rs) 使用原生窗口。Core 提供的独立浏览器面板有自己的资源目录和访问入口，桌面包仍需携带这份资源。

## 配置事务

| 阶段 | 判断依据 |
|---|---|
| 编辑中 | 编辑器保存尚未提交的改动。取消时放弃草稿。 |
| 已保存 | 配置成功写入磁盘，作为下次启动的输入。 |
| 运行中 | 运行快照反映 Core 确认应用的配置、节点和出口。 |

切换到运行配置中已有的节点时可以通过 selector 热切。其他修改按变更类型走热应用、待确认或受控重建。保存成功、Core 接受变更、实际流量命中规则需要分别核实。

## 代理运行时

`ProxyRuntime` 保留为跨领域事务 façade。它负责起停、受控重启、配置世代、真实
selector 切换事务和运行快照提交。以下独立负责模块已从根文件中分离：

- `runtime/proxy/system_takeover.rs`：系统代理接管、恢复快照、marker 和残留检测。
- `config-engine::node_dns`：节点 DNS 上游/decoy 的纯规划与内核隔离策略生成，不持有网络任务或监听端口。
- `runtime/proxy/selector_reconcile.rs`：latest-wins 意图、单飞 reconcile、脏位与退避唤醒。
- `runtime/proxy/network_settle.rs`：起核、TUN selector 校正与恢复探测之间的 RAII 计数门。
- `runtime/route_binding.rs`：按真正承流 endpoint/detour 根规划绑定网卡，不遍历并阻断空闲节点。

selector 不拥有
`switch_serial`；它只生成意图，真实 config CAS、gRPC I/O、lifecycle 复核和运行快照提交仍在 façade
的一条事务内。

## DNS 与网卡路由

DNS 服务器、DNS 服务器组、DNS 规则和默认解析行为是一等配置，不是流量路由规则的附属字段。
普通查询交给 sing-box 原生 DNS 规则与服务器组。节点拨号通过 `domain_resolver` 的
`node-bootstrap` 策略调用内核原生 evaluate/respond 竞速：Tier1 加密优先、Tier2 后备，单候选
1500ms、A/AAAA 与两层共享 2s。候选禁缓存，最终选中正/负响应由内核现有 Client 缓存。
App 不再拥有节点 DNS UDP 服务、动态端口、故障回退服务或候选连接路由豁免。
系统 DNS 接管/恢复、明确的 dns-bootstrap 引导及普通 DNS Groups 保持独立。
Tailscale 控制面和 DERP 沿用节点解析设置。开启按名解析时，提供 MagicDNS 的节点在竞速策略中
排除自身的解析服务，避免启动时递归依赖。custom
原始 JSON 的显式 resolver 不覆盖。节点 bind_interface 不代表 DNS 候选继承相同网卡。
此策略要求通过独立验收的新核心；旧核心应明确拒绝新字段，禁止恢复本地服务作为降级。

网卡决策顺序为：节点显式绑定 → 订阅策略 → 全局默认 → TUN 会话期特殊逐目的路由 → 内核自动探测。
TUN 起核前会同时读取节点目的出口与默认出口：两者相同就不写 `bind_interface`，由 sing-box 原生
`auto_detect_interface` 跟随 Wi-Fi/有线默认路由；只有两者不同时才生成会话级绑定。显式绑定失效时
fail-closed，不静默换网卡；陈旧会话推断不写回用户配置，可回退到内核自动探测。
System Proxy/Manual 在无显式绑定时不下发全局 `auto_detect_interface`，由 OS 每次按目标地址选路。

网络 watcher 只消费外部网络事实：Windows 原生回调按本次 TUN 的接口索引过滤 Polaris 自己批量安装/
删除的路由，Linux 按固定 TUN 接口 token 过滤，避免“自身路由变化 → 重启 → 再次安装路由”的反馈环。
普通默认出口变化由 sing-box 原生监控关闭旧连接、让新连接跟随新接口，不重启进程；特殊逐目的路由、
未解析候选或显式接口恢复才进入 Polaris 的去抖受控重启。

## 长期任务与有界状态

- Taildrop：最多 4 个并发任务、每任务 128 个文件、32 份任务快照；任务有 ID、取消信号和代次事件，窗口
  重开从 runtime 快照恢复，不把对话框存活期当成任务存活期。
- 订阅/资源/内核调度器：单飞、挂起补更、退避和锁毒恢复；重复 `start` 幂等。
- 解锁检测、节点测速和去抖重启：新一轮会取消旧一轮，不只用令牌忽略旧结果而任由旧任务继续占用资源。
- stats：按 topic 订阅和窗口可见性逐级启停 worker；已结束连接、聚合榜和 relay 通道均有容量上限。

## 特权与错误边界

特权 helper 只接受协议中白名单命令。token 由 OS CSPRNG 生成；含密文件以 0600/平台 ACL 创建。
Linux 特权日志通过已打开的父目录 fd 与 `O_NOFOLLOW` 创建；macOS 从 `/` 逐级 `openat(O_NOFOLLOW)`，
Windows 逐级持有 no-reparse/no-share-delete handle。current 与 `.1` 在起核前同时预开，运行期只在已持有
对象间 copy/truncate；安全打开失败会关闭日志能力并继续排空 pipe，不能退回按路径写。Windows 命名管道
安全描述符创建失败时 fail-closed。

helper v1 的安全承诺明确以“同一登录账户可信”为边界：token 与 `conf_dir` 都属于该账户，该账户能写配置
及其资源引用；路径白名单只约束 helper 自己的 cfg/log 操作数，不沙箱 root/SYSTEM child 对配置内容的消费。
若未来需要抵抗已经取得同账户执行权的恶意进程，必须验证签名 app identity，并由 helper 生成/封存完整
config/resource closure；`canonicalize` 或只暂存主 JSON 都不能建立这条新边界。

跨进程返回的 `message` 和 `detail` 供脱敏诊断。用户可见错误按稳定错误码选择本地化文案。
未知错误显示通用失败信息，避免透出路径、PID、命令、系统原文或内核输出。

## 大文件判定准则

文件长度是复审信号，不是拆分目标。只有同时满足以下条件才继续拆：

1. 存在独立状态、资源或不变式的职责明确的模块；
2. 边界不切断一个事务、锁序或 generation guard；
3. 拆分后不需要反向暴露大量内部状态或制造循环依赖；
4. 行为门能证明等价，而不是只有源码字符门。

以应用更新为例，`slint_extras/update_popup.rs` 负责窗口和交互，
`runtime/updater.rs` 负责更新事务与弹窗会话。内核随安装包交付。下载、校验和安装复用同一个更新流程。

## 命名与兼容边界

Rust 模块和函数使用 `snake_case`。系统组件名、Swift 与 JNI 接口、配置字段、错误码、
本地化键和安装器资源名按各自协议保留。当前应用代码位于 `app/`，Android 和 Apple 工程分别位于 `app/mobile/android/` 和 `app/mobile/apple/`。

## 验证分层

- [无窗口检查](../ui/slint/TOOLCHAIN.md)覆盖 Slint 组件、Rust 模型和操作回调。
- [构建和打包检查](build-and-package.md)核对依赖、原生入口、内核来源和随包资源。
- 安装、升级、卸载、窗口行为及网络接管需要核对对应平台的实际行为。执行会更改网络状态的测试前记录原状，结束后核对恢复结果。
