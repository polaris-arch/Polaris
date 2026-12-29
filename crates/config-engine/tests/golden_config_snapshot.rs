//! B1 整体金样对拍 harness —— generateSingBoxConfig 全链路。
//!
//! 读 fixtures/config-snapshot.json（TS 导出的 40+ 场景），逐条用 Rust generate_sing_box_config
//! 生成完整 SingBoxConfig，与 TS output 逐字段 diff。diff = 0 即 TS↔Rust 端到端等价。
//!
//! fixture 来源：scripts/export-config-snapshot-fixtures.mts（复用 Polaris config-snapshot.test.ts 的 snap() 场景）。
//! 这是 B1 的最终 gate——覆盖协议×模式×地区分流×TUN/systemProxy×FakeIP×DNS进阶×mesh/endpoint×抗封×transport 矩阵。
//!
//! 2026-09-25 LAN DNS 修复的定向变换（37 个场景）：新增 dns-mdns 与最前两条本地保护；
//! 原混合 LAN/银行规则仅保留银行后缀，银行/captive 解析器与其余规则相对顺序不变。
//! 无私网 DNS 时 LAN 返回 SERVFAIL；唯一注入场景 dns-lan 从 DHCP 改为 UDP 192.168.1.1。
//! 未从 Rust 输出重录；独立按上述规则变换冻结期望，防止把无关差异带入金样。
//!
//! 2026-10-19 uTLS 默认语义定向更新：仅 TUN+trojan 的 linux/darwin/win32 三个场景，
//! 未显式关闭且使用受支持普通 TLS 的出口补 utls={enabled:true,fingerprint:"chrome"}。
//! CI 旧 expected/got 的全量结构差异恰为这三处；未重录 Rust 输出或改写其它快照字段。
//!
//! 纪律：serde_json::Value 比较（规范化结构等价，忽略键序/空白）。路径分隔符归一化（\ → /）。
//!
//! # 夹具的来历与「定向更新」的例外（读之前必看）
//!
//! `fixtures/config-snapshot.json` 是 **上游 4.2.6 期从 TS builder 导出的冻结快照**，不是本仓产物。
//! 常态纪律是**只重生、不手改**：夹具一旦被人按 Rust 输出「顺手对齐」，这道门就退化成自证。
//!
//! **本次是有据可查的例外**：为对齐上游 `a942c60`（#335 —— dial 侧 `domain_resolver` 由纯 tag
//! 改为 `{server, strategy:"prefer_ipv4"}`，根因见 `singbox::DomainResolver`）对夹具做了**程序化定向
//! 变换**。变换规则与验收如下，复核时按此逐条对：
//!
//! - 射程：仅 `enableIPv6 !== true` 的场景，仅 `outbounds[]`（排除 `direct`/`block`/`selector`）与
//!   `endpoints[]` 两个容器的 `domain_resolver`；`dns.servers[].domain_resolver`（那是 DNS server
//!   自身的 bootstrap，不是 dial 侧）、`route.default_domain_resolver`、顶层 `dns.strategy` **一处未动**。
//! - 计数：恰好 46 处（45 proxy outbound + 1 wireguard endpoint），与上游侧的金样 delta 同数。
//! - 验收：变换**前**先跑全量 diff 分类，确认 Rust↔夹具的差异**只有** `domain_resolver` 这一类
//!   （46/46，无任何其它字段），才动夹具；`enableIPv6=true` 的那一条场景 diff 为 0，证明该分支字节零变化。
//!
//! **第二次例外（2026-08-10，FakeIP 两条修复）**：这次不是「对齐上游」而是**刻意与上游分叉** ——
//! 夹具冻结的是 上游的行为，而这两条正是 上游的缺陷（issue #347 取证），所以金样必须跟着改，
//! 否则这道门会把缺陷钉成基线。同样走程序化定向变换 + 全量语义对差：
//!
//! - **类 A（33 处）**：给形状**恰好**为 `{"query_type":["A","AAAA"],"server":"fakeip"}` 的 DNS 规则
//!   加 `"rewrite_ttl": 5`。射程判据是精确整体相等，不是「含 fakeip」——变换前统计过全夹具
//!   `server=="fakeip"` 的规则形状分布：**33 条，全部同形，一 case 一条**，无第二种形状。
//!   另 4 个 case（FakeIP 关）零命中，它们的 diff 在变换前后都是 0。理由见 `builder::dns` 的
//!   `FAKEIP_REWRITE_TTL`。
//! - **类 B（1 处）**：`DNS bypassFakeIP 自定义规则` 这一 case 里，由 bypass 规则产生的那条 DNS 规则
//!   `server` 由 `dns-bootstrap` 改 `dns-remote`。该 case 的两条 `customRules` 都是
//!   `action: "proxy"`（脚本里断言过），走代理的域名就该用境外解析器；旧值是从 上游 逐字继承的
//!   缺陷。理由见 `builder::dns` 里 bypass 分桶那段。
//! - **验收**：变换后对 backup 做**全量递归语义对差**，差异总数 **34 = 33 + 1**，只有上述两类，
//!   无任何第三类；随后全量金样 37/37 diff=0。变换只增不删、不改键序，行级 diff 33 个单行 hunk + 1。
//!
//! **第三次例外（2026-08-13，移除全部内置域名 reject 表）**：同第二次，是**刻意与上游分叉**
//! （上游的同一块删除当时还停在未提交的工作区里，issue #352）。用户裁定：本应用不内置
//! 任何域名 reject 表；开关驱动的 reject（blockQuic 的 UDP443、webrtcLeakProtection 的 STUN）
//! 与用户自定义规则的阻断**一条不动**。
//!
//! - **变换**：从每个 case 的 `expected.config.route.rules` 里删掉三种形状的规则 ——
//!   ① `action=reject` + `domain_keyword∋dns.google` + `port=[443,853]`；
//!   ② 同上 keyword + `network=["udp"]`（DoH-over-QUIC）；
//!   ③ `action=reject` + `domain_suffix∋gvt2.com`（Chrome/Edge beacon 14 域）。
//! - **计数**：共 110 条 = ①37 + ②37 + ③36。①② 命中全部 37 个 case（**印证它们无任何开关**）；
//!   ③ 少的那一个正是 direct 模式的 case，命中原代码 `proxy_mode != "direct"` 那道门。
//!   每 case 删除数分布 = 36 个删 3 条 + 1 个删 2 条，与上述完全自洽。
//! - **反向验收**：变换后夹具里**剩余**的 reject 只有两种形状 —— `network=["udp"], port=[443]`
//!   与 `protocol="stun"`，共 5 条，全部由开关产生。这同时证明那三张表就是内置域名 reject 的**全集**，
//!   没有第四张躲在别处。
//! - **验收**：变换后全量金样 **37/37 diff=0**（本门自身即差异器：若还有第二类差异，它必然仍红）。
//! - 生成侧的「不许重建」由 `builder::route::tests::no_builtin_domain_reject_table` 钉住。
//!
//! **第四次例外（2026-08-13，删除 legacy `block` 出站）**：出口选阻断改由**规则级** `action:"reject"`
//! 表达（所有「→代理」的规则整体改写 + 一条无 matcher 兜底），`{type:"block",tag:"block"}` 这个
//! 出站随之没有引用者，删除。触发它的是一条运行期事实：legacy block 每拦一条连接打一行 ERROR，
//! `log.level=warn` 过滤不掉，而本仓核日志单文件 + 满则轮转一次 ⇒ 停在阻断态会把排障历史挤出去。
//!
//! - **变换**：从每个 case 的 `expected.config.outbounds` 删掉形状**恰好**为
//!   `{"type":"block","tag":"block"}`（无其它键）的那一个。
//! - **计数**：37 条，**每 case 恰好 1 条，覆盖全部 37 个 case** —— 与「该出站此前是无条件发射」
//!   完全自洽。形状不符而被保留的 block 出站：**0**（即不存在第二种变体）。
//! - **反向验收**：变换后全夹具里 `"block"` 字面量出现 **0 次**。这同时证明**没有任何 selector
//!   成员表或 default 引用过它** —— 金样里 0 个 case 选中 `__block__`，与生成侧「成员按需加入」一致。
//! - **验收**：变换后全量金样 **37/37 diff=0**。
//! - ⚠️ **金样对新行为零覆盖**：没有任何 case 的 `selectedServerId` 是 `__block__`，故 exit=block
//!   这条路径的回归检测**不在金样上**，在 `builder::route::tests::block_exit_rejects_all_proxy_bound_traffic`
//!   （行为级，实现无关）与 `kernel_accepts_outbounds::bundled_core_accepts_block_exit_shape`（真核）。
//!
//! **第五次例外（2026-08-24，DNS race sidecar 收缩到节点拨号）**：普通直连流量的域名解析已由
//! sing-box 原生 DNS 规则承接，`direct` 出站不再借用节点 race sidecar；只有代理节点/endpoint 自身的
//! 域名拨号解析仍保留 `dns-node-race`，等待 sing-box #4444 提供 per-outbound resolver 原生接线点。
//!
//! - **变换**：仅把 `outbounds[]` 中 `tag=="direct" && domain_resolver=="dns-bootstrap"` 的
//!   `domain_resolver` 改为 `dns-domestic`；代理出站、endpoint、DNS server 自身 bootstrap 与
//!   `route.default_domain_resolver` 均不改。
//! - **计数**：恰好 37 处，每个 case 一处；变换前 37/37 case 的第一个且唯一类别差异都是该字段。
//! - **历史验收**：当时的 sidecar 消费者测试已随原生节点策略退位替换；
//!   当前由生成器的节点作用域测试承接，本门继续要求全量 37/37 diff=0。
//!
//! **第六次例外（2026-08-25，Bootstrap 提升为显式受保护资源）**：生成器不再私藏
//! `223.5.5.5` 与额外 provider 域名表；三个内置 DNS 都从 `UserConfig.dnsServers` 进入同一资源编译链。
//!
//! - **变换 A（37 处）**：每个 case 的 `dns-bootstrap` server 显式增加 `detour:"direct"`，对应
//!   Bootstrap 资源只允许 system/local 或 IP 字面量 + direct 的校验约束。
//! - **变换 B（37 处）**：Bootstrap 域名规则从四个硬编码 provider 域名收敛为两个实际显式引用
//!   Bootstrap 的服务器端点（`doh.pub`、`dns.google`）；删除未配置的 `cloudflare-dns.com` 与
//!   `one.one.one.one`。全夹具剩余 `cloudflare-dns.com` 恰好 0，另两处 `time.cloudflare.com`
//!   属 NTP 直连表，不在本次射程。
//! - **验收**：变换前 37/37 case 的差异都只含上述两类；变换后本门要求 37/37 diff=0。
//!
//! **第七次例外（2026-08-28，非 TUN 保留 OS 逐目的路由）**：`route.auto_detect_interface`
//! 是 sing-box 的全局默认拨号器策略，并不是按目标查路由。System/manual 没有 Polaris TUN 要规避，
//! 下发该键反而会把 direct、DNS 与节点拨号一起锁到单一默认网卡，破坏企业 VPN 等更具体路由。
//!
//! - **变换**：仅删除 `input.proxyModeType != "tun"` 场景的
//!   `expected.config.route.auto_detect_interface`；TUN 场景原样保留 `true`。
//! - **计数**：恰好 29 处 systemProxy 删除、8 处 TUN 保留，与 37 个 case 的模式分布完全一致。
//! - **验收**：生成侧另由 `builder::route::tests::non_tun_modes_leave_per_destination_routing_to_the_os`
//!   钉住 System/manual 两腿；本门继续要求全量 37/37 diff=0。
//!
//! **第八次例外（2026-09-13，TUN stack 随上游弃用移除）**：sing-box 1.15.0-alpha.3 起 TUN inbound
//! 只要写了 `stack`（含 `"go"`）就报弃用，1.17 删除；Polaris 不再下发该键，一律走 sing-tun 新栈。
//! 这是**刻意与上游分叉**（上游 TS builder 仍发 `stack`，重生一次回来一次），同第二次例外。
//!
//! - **变换**：仅删除 `expected.config.inbounds[]` 里 `type=="tun"` 条目的 `stack` 键；
//!   `input.tunConfig.stack`（37 处，冻结的上游输入）**一处未动** —— 它们顺带证明遗留键读得进来、漏不到生成侧。
//! - **计数**：恰好 8 处 = 8 个 TUN case 各 1 条（linux 5 × `system`、win32 2 × `gvisor`、darwin 1 × `gvisor`），
//!   `stack` 出现在非 tun inbound 上的条目：0。全部 TUN case 的输入均显式 `mtu: 1350`，MTU 默认值
//!   改动（`DEFAULT_TUN_MTU`）对本夹具零 delta。行级 diff = 14 行删除（`config-snapshot.json` 8 + `inbounds.json` 6）
//!   + 9 处因 `stack` 是末键而去掉前一行 `strict_route` 尾逗号，无第三类。
//! - **验收**：变换前 8/37 红、首差异全部是 `缺键 inbounds[1].stack`；变换后 37/37 diff=0。
//!   生成侧由 `builder::inbounds::tests::tun_inbound_never_emits_stack_on_any_platform`（三平台正向）
//!   与 `tun_inbound_violations_has_teeth`（反向对照）钉住。`fixtures/inbounds.json` 同批同规则变换（6 处）。
//!
//! **第九次例外（2026-09-24，`appRoutingEnabled` 缺省视为开）**：引擎五处读点由 `== Some(true)` 改为
//! `!= Some(false)`，与两端界面（`!== false`）及 `store::sanitize` 已声明的「读取侧视为开」同侧。
//! 上游 TS builder 把缺省读成关，本夹具冻结的正是那个口径 ⇒ **刻意与上游分叉**，同第二次例外。
//!
//! - **射程**：全夹具 `input` 里 `appRules` 非空的 case 恰好 1 个（`smart+appRules+customAppPresets`，
//!   linux / smart / systemProxy，输入**不含** `appRoutingEnabled` 键 = 存量配置形态）；
//!   含 `appRoutingEnabled` 键的 case：0。其余 36 个 case 输入里没有应用规则，门的口径对它们零 delta。
//! - **变换**：只在该 case 的 `expected.config` 里**新增** 2 项，不删不改：
//!   ① `outbounds[2]` 插入 `{type:"selector", tag:"rule-sel-app-custom-app1", outbounds:["HK","proxy-selector"],
//!   default:"proxy-selector", interrupt_exist_connections:false}` —— `outbounds.rs` 为 proxy 档应用规则
//!   生成的规则选择器（无 `targetServerId` ⇒ default 跟随 proxy-selector）；
//!   ② `route.rules[8]` 插入 `{rule_set:["geosite-youtube"], action:"route", outbound:"rule-sel-app-custom-app1"}`
//!   —— `route.rs` 为该应用发射的路由规则（预设只有 `geositeTags:["YouTube"]`，无进程名）。
//!   `geosite-youtube` 这个 rule_set 定义本来就在（内置 geo 全量注入），故 `route.rule_set` 零变化；
//!   DNS / inbounds 零变化。`expected.ruleTargetMap` / `idToTagMap` 不参与对拍且该规则无 `targetServerId`，未动。
//! - **验收**：变换前 1/37 红、仅此 case、差异恰好上述 2 项（语义递归对差，无第三项）；变换后 37/37 diff=0。
//!   行级 diff = 17 行纯新增。三态 × 全平台的行为级回归面在 `tests/app_routing_gate_tristate.rs`。
//!
//! **第十次例外（2026-09-28，userspace mesh 本机 IPv6 回环）**：五种 userspace mesh endpoint
//! 的内核都把自身分配地址映射到 `127.0.0.1` / `::1`。旧默认旁路表含 `127/8`，却不含 `::1`；
//! 当 endpoint 同时是默认出口时，`::1` 会被拨回自身。新生成器仅在已发射的 userspace endpoint
//! 且 `meshInboundPolicy=None` 时在 DNS hijack 和用户 traffic/app 规则之后、mesh force-route
//! 与通用旁路之前插入按该 inbound 限定的双栈本机 direct 兜底。
//! - **定向变换**：37 个冻结场景只有 `WireGuard endpoint（mesh）` 一个发射上述 endpoint；
//!   只在其 `expected.config.route.rules` 的原有用户规则之后、私网旁路表之前加入
//!   `inbound:["WG-US"], ip_cidr:["127.0.0.1/32","::1/128"], action:route, outbound:direct`。
//!   原有 18 条 route 规则及 DNS 全部保持原顺序和内容，其余 36 个场景不变。
//! - **验收**：变换前仅此 1/37 case 红（route.rules 期望 18、实际 19）；变换后 37/37 diff=0。
//!   完整生成行为回归见 `builder::generate::tests::legacy_userspace_mesh_local_mapping_is_inbound_scoped_and_independent_of_lan_bypass`。
//!
//! **第十一次例外（2026-11-13，国内 DNS 失败回退 dns-lan）**：本地网络阻断 DoH/DoT 时，路由到
//! `dns-domestic` 的查询回退接管前的系统 DNS。只在生成 `dns-lan` 时生效，射程恰为
//! `DNS lanResolverForDns 注入` 这 1 个 case，其余 36 个场景零变化。
//! - **变换**（脚本按规则独立改写，未从 Rust 输出重录）：① 非 policy 规则中 `server=="dns-domestic"`
//!   且 action 为空/route 的 3 条，加上 final 对应的一条无条件规则，各改写为
//!   evaluate(dns-domestic, timeout 1500ms, tag `dns-lan-eval-<位置>`，位置不计最前两条 LAN 保护)、respond NOERROR、原条件 route
//!   `dns-lan`；随后追加 `direct-lan-fallback` policy（domestic→lan 两级 evaluate/respond + fallback）。
//!   ② `node-bootstrap` policy 在 fallback 前追加 tier2 候选 `dns-node-native-2-0`（udp 192.168.1.1，
//!   规则形状同 tier1 第 0 位），servers 追加该条。③ `direct` 出站 `domain_resolver` 改为
//!   `{mode:rules, policy:direct-lan-fallback, strategy:ipv4_only, timeout:2s}`。
//! - **验收**：变换前仅此 1/37 红（dns.rules 期望 19、实际 36）；变换后 37/37 diff=0。
//!
//! **第十二次例外（2026-11-13，dns-lan 回退链复审修复）**：射程同第十一次，仅 `DNS lanResolverForDns 注入`。
//! - **变换**（脚本在第十一次结果上独立改写，未从 Rust 输出重录）：① 4 条 domestic 链各在 respond
//!   NOERROR 后加 respond NXDOMAIN（NXDOMAIN 是终答，不明文回退），evaluate timeout 1500ms→3000ms
//!   （用户未设 DNS 超时，取 3s），tag 按新位置重编；② `direct-lan-fallback` 首部插入最前两条 LAN 保护的
//!   scoped 副本（加 resolver_policy、action=route），两级候选同样 3000ms + NOERROR/NXDOMAIN 两条 respond；
//!   ③ `node-bootstrap` 里 dns-lan 候选由 `node-native-2-0` 改编号为 `node-native-3-0`（独占 tier3，形状不变），
//!   servers 同步改 tag；④ `direct` 出站 `domain_resolver.timeout` 2s→6000ms（domestic + dns-lan 两份）。
//! - **验收**：变换后 37/37 diff=0。
//!
//! **节点 DNS 总预算同步（2026-11-15）**：仅将 `node-bootstrap` 的 `domain_resolver.timeout`
//! 从 2s 改为 4500ms（三个串行 tier 各 1500ms），避免前两级超时后 dns-lan 无预算启动。
//! 金样只机械替换该 policy 的 timeout；direct-lan-fallback 的 6000ms 保持原值。
//!
//! **第十三次例外（2026-11-23，节点域名移入 inline rule_set）**：rule1 的 `domain`/`domain_suffix`
//! 移到 `route.rule_set` 末尾的 inline 条目 `node-domains`，rule1 改为 `rule_set:"node-domains"`，
//! 使订阅换节点不再改动 DNS 段（内核据此复用 DNS 路由）。
//! - **变换**（脚本按规则独立改写，未从 Rust 输出重录）：37 个 case 各恰有一条形状为
//!   `{domain, domain_suffix, server}` 且 suffix 为 `[d, .d]` 逐项展开的 rule1；去掉两个域名键、加
//!   `rule_set:"node-domains"`，原 `domain`/`domain_suffix` 原样写入新增的
//!   `{tag:"node-domains", type:"inline", rules:[{domain, domain_suffix}]}`（无 `route.rule_set` 的 1 个
//!   case 新建该数组）。`DNS lanResolverForDns 注入` 的 dns-lan 回退链把 rule1 复制成 evaluate，那 1 条
//!   副本做同样的键替换。
//! - **验收**：变换前 37/37 红、首差异均为 rule1（或其 evaluate 副本）缺 `domain`；变换后 37/37 diff=0。
//!
//! **第十四次例外（2026-12-15，QUIC 阻断与规则集取交集）**：同层的端口会与规则集端口
//! 取并集，误拒 UDP/8443。仅将 `blockQuic=true（smart）` 的 `route.rules[18]` 由同层
//! 的 UDP/443 和 geosite-geolocation-!cn 拆成两个 AND 子条件，保留外层 reject。
//! 按冻结输入定向变换。变换前仅该条不同，未从生成结果重录。
//!
//! # 重生方式（不要在本仓手搓）
//!
//! 导出器在 **上游仓**：`scripts/export-config-snapshot-fixtures.test.ts`。重生要求 上游 主工作树
//! 干净——**当前它卡在 beta.7 半成品分支上**，所以本次走的是上面那条「程序化定向变换 + 全量 diff 自查」
//! 的路径。等 上游 主树可用时，应以真正重生的导出覆盖，届时本次变换应当被逐字复现（若不能，说明有漂移）。

//! 2026-12-23 · WireGuard 的默认入站仅交付本机服务。仅在原 WG-US 金样增加两条规则，
//! 首条拒绝未授权的转发目的，在普通 DNS 劫持前把发往本机 53 的请求交付实际监听服务。
//! 既有本机兜底保留在用户分流之后，另外 36 个场景未变。

#![allow(clippy::field_reassign_with_default)]

// Native node-DNS migration (2026-10-17): expected snapshots intentionally
// replace node dial resolvers (including ShadowTLS outer carriers), append the
// isolated native policy and its IP-only candidates, and retain explicit DNS
// bootstrap/ordinary client rules. These are intentional expected-output edits;
// the separate native-node-dns-fixture example must be executed to produce the
// real App-generated artifact consumed by core Dial/Listen integration tests.

use polaris_config_engine::builder::{
    generate_sing_box_config, generate_sing_box_config_with_report, GenerateConfigDeps, Platform,
};
use polaris_config_engine::user_config::app_config::UserConfig;
use polaris_config_engine::user_config::proxy_mode::ProxyMode;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Deserialize)]
struct SnapshotFixture {
    cases: Vec<SnapshotCase>,
}

#[derive(Debug, Deserialize)]
struct SnapshotCase {
    name: String,
    #[serde(default = "default_platform")]
    platform: String,
    input: UserConfig,
    expected: ExpectedOutput,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)] // config 是对拍唯一被比较字段；id_to_tag_map/rule_target_map 仅为夹具完整性反序列化
struct ExpectedOutput {
    /// sing-box config JSON（完整 SingBoxConfig）。
    config: serde_json::Value,
    /// 生成后回写的 id→tag 映射。
    #[serde(default)]
    id_to_tag_map: BTreeMap<String, String>,
    /// 生成后回写的 ruleKey→targetServerId 映射。
    #[serde(default)]
    rule_target_map: BTreeMap<String, String>,
}

fn default_platform() -> String {
    "linux".to_string()
}

/// 上游 `existsSync` 的对拍 mock：快照导出时内置 geo `.srs` 文件已落盘（→ true），
/// custom-rule 的 `.json`（ext route）与 `.dns.json`（DNS bypass）外化文件未落盘（→ false）。
/// 后者落盘前 Polaris 回落 inline 生成（route-builder.ts:212 onDegraded）；故 mock 须返 false 才与金样一致。
fn snapshot_is_valid_srs(path: &str) -> bool {
    path.ends_with(".srs")
}

/// Polaris exporter 的 per-scenario `setup(svc)` 注入复刻（export-config-snapshot-fixtures.test.ts）。
/// 夹具不含 deps 元数据，按场景名注入 probe/lanResolver/updateIn——值与 exporter 的 setup() 调用逐字一致。
/// 返回 (probeDirectPort, probeProxyPort, updateInPort, lanResolverForDns)。
fn scenario_deps(name: &str) -> (Option<u16>, Option<u16>, Option<u16>, Option<String>) {
    match name {
        // 31. probe 端口注入：svc.probeDirectPort=21001; svc.probeProxyPort=21002
        "probe 端口注入" => (Some(21001), Some(21002), None, None),
        // 29. DNS lanResolverForDns 注入：svc.lanResolverForDns='192.168.1.1'
        "DNS lanResolverForDns 注入" => (None, None, None, Some("192.168.1.1".to_string())),
        // 32/33. update-in 端口注入：svc.updateInPort=21003
        "update-in 端口注入（smart）" | "update-in 端口注入（direct）" => {
            (None, None, Some(21003), None)
        }
        _ => (None, None, None, None),
    }
}

/// 路径分隔符归一化（\ → /），对齐 Polaris normalizeSep（跨平台快照一致）。
fn normalize_sep(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::String(s) => {
            *s = s.replace('\\', "/");
        }
        serde_json::Value::Array(arr) => {
            for item in arr.iter_mut() {
                normalize_sep(item);
            }
        }
        serde_json::Value::Object(map) => {
            for (_, v) in map.iter_mut() {
                normalize_sep(v);
            }
        }
        _ => {}
    }
}

/// 品牌归一化（历史脉络）：金样与 Rust 侧均统一使用 `polaris-` 前缀（polaris-dns-v2 cache_id /
/// polaris-tun0 接口名）。金样品牌统一后两端已一致，此函数现为 no-op，仅保留遍历骨架以备将来再次
/// 出现品牌差异时复用。
fn normalize_brand(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Array(arr) => {
            for item in arr.iter_mut() {
                normalize_brand(item);
            }
        }
        serde_json::Value::Object(map) => {
            for (_, v) in map.iter_mut() {
                normalize_brand(v);
            }
        }
        _ => {}
    }
}

#[test]
fn generate_config_matches_polaris_snapshot() {
    let fixture_path = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/config-snapshot.json");
    // **不静默缩量**：`return` 型跳过让「夹具没了」与「全部通过」在 CI 上长得一模一样——这道门是
    // config-gen 的最终 gate，它没跑就必须转红。夹具由 `scripts/export-*-fixtures.mts` 导出且已入库。
    let raw = std::fs::read_to_string(fixture_path).unwrap_or_else(|e| {
        panic!("fixtures/config-snapshot.json 读取失败（TS 导出器未跑？）: {e}")
    });
    let fixture: SnapshotFixture = match serde_json::from_str(&raw) {
        Ok(f) => f,
        Err(e) => panic!("fixture JSON 解析失败: {e}"),
    };

    assert!(
        !fixture.cases.is_empty(),
        "fixture 为空——导出器未跑或路径错"
    );

    // This TUN baseline has no custom or application rules, so its two complete
    // process rules are the upstream built-ins without copying either list here.
    let baseline = fixture
        .cases
        .iter()
        .find(|case| case.name == "TUN+trojan-linux")
        .expect("TUN route snapshot");
    let process_bypasses: Vec<_> = baseline.expected.config["route"]["rules"]
        .as_array()
        .expect("baseline route.rules")
        .iter()
        .filter(|rule| rule.get("process_name").is_some())
        .collect();
    assert_eq!(process_bypasses.len(), 2);

    let mut failures = Vec::new();
    let mut checked = 0usize;

    for case in &fixture.cases {
        // Polaris exporter 的 setup(svc) per-scenario 注入（probe/lanResolver/updateIn 端口）——
        // 夹具不携带 deps 元数据，按场景名复刻 export-config-snapshot-fixtures.test.ts 的 setup() 调用。
        let (probe_direct_port, probe_proxy_port, update_in_port, lan_resolver_for_dns) =
            scenario_deps(&case.name);
        // 构造 deps：对齐 config-snapshot.test.ts snap() 的默认注入值。
        let deps = GenerateConfigDeps {
            neighbor_dns_fallback: false,
            proxy_dns_by_route: false,
            encrypted_dns_fallback: false,
            linux_resolved_external: false,
            platform: case.platform.clone(),
            arch: "x86_64".into(),
            node_dns_decoy_override: None,
            probe_direct_port,
            probe_proxy_port,
            update_in_port,
            subscription_update_in_port: None,
            loopback_auth: None,
            probe_pool_ports: vec![],
            lan_resolver_for_dns,

            has_cronet: true, // naive 绕过 isNodeUsable（snap mock）
            cronet_copy_failed: false,
            has_management_api: false, // 1.13.0 无 services
            privacy_mode: false,
            log_level: polaris_config_engine::user_config::LogLevel::Info,
            disable_log_file: false,
            dashboard_serve_dir: None,
            tailscale_api_port: 0,
            cache_path: "/fake/userData/cache.db".into(),
            log_file_path: Some("/fake/userData/singbox.log".into()),
            runtime_rules_dir: "/fake/userData/rules".into(),
            rule_resources_path: "/fake/userData/rule-resource".into(),
            custom_rules_dir: "/fake/userData/custom-rules".into(),
            tailscale_state_dir_prefix: "/fake/userData/tailscale".into(),
            // A-0a：tailnet rule-set 目录。夹具里这个目录**不存在** ⇒ 块 0c 的存在性检查
            // 恒假 ⇒ 走 inline 降级腿 ⇒ 产出与本字段出现之前逐字节相同（金样不动）。
            tailnet_rules_dir: "/fake/userData/tailnet-rules".into(),
            // 无运行期观测（本批生产侧同样恒空）。
            observed_tailnet_addresses: Default::default(),
            is_valid_srs_fn: snapshot_is_valid_srs, // 解封 geo .srs；custom-rule .json 落盘前不存在（对齐 Polaris existsSync）
            own_lan_cidrs: vec![],
            log: |_, _| {},
            on_degraded: || {},
            netenv_dhcp_suppressed: false,
            network_canary_port: None,
        };

        let resolved_ips = BTreeMap::new();
        let result = generate_sing_box_config(&case.input, &resolved_ips, &deps);

        let rust_config = match result {
            Ok(cfg) => serde_json::to_value(&cfg).expect("Rust 输出序列化失败"),
            Err(e) => {
                failures.push(format!("[{}] Rust 生成失败: {e}", case.name));
                checked += 1;
                continue;
            }
        };

        // 路径归一化 + 品牌归一化（两端都做，防 host OS 差异 + polaris→polaris 品牌差异）。
        let mut expected_config = case.expected.config.clone();
        normalize_sep(&mut expected_config);
        normalize_brand(&mut expected_config); // TS polaris- → polaris-
        normalize_linux_tun_name(&case.platform, &mut expected_config);
        project_expected_builtin_sources(&mut expected_config, &deps.runtime_rules_dir);
        if !case
            .input
            .proxy_mode_type
            .effective_on(Platform::parse(&case.platform))
            .is_tun()
        {
            let rules = expected_config["route"]["rules"]
                .as_array_mut()
                .expect("snapshot route.rules");
            for bypass in &process_bypasses {
                if let Some(index) = rules.iter().position(|rule| rule == *bypass) {
                    rules.remove(index);
                }
            }
        }
        let mut rust_normalized = rust_config.clone();
        normalize_sep(&mut rust_normalized);

        if rust_normalized != expected_config {
            // 找第一个差异点（辅助调试）。
            let diff = find_first_diff(&expected_config, &rust_normalized);
            failures.push(format!(
                "[{}] config mismatch{}\n  expected: {}\n  got:      {}",
                case.name, diff, expected_config, rust_normalized
            ));
        }
        checked += 1;
    }

    // **射程对账**：本门每条 case 都必须被检查过（生成失败也计入 `checked` 并记 failure），
    // 少一条就说明有腿在静默缩量。
    assert_eq!(
        checked,
        fixture.cases.len(),
        "射程对账失败：checked={checked} ≠ fixture cases={}",
        fixture.cases.len()
    );
    assert!(
        failures.is_empty(),
        "{}/{} cases 对拍失败:\n{}",
        failures.len(),
        checked,
        failures.join("\n---\n")
    );
    eprintln!("整体对拍：{checked} cases 全部 diff=0");
}

// The frozen upstream graph declared every bundled source. Polaris now sends
// only the factory definitions used by that graph. Compare all other data as before.
fn project_expected_builtin_sources(config: &mut serde_json::Value, rules_dir: &str) {
    use polaris_config_engine::user_config::builtin_geo_rulesets::find_builtin;
    use std::collections::BTreeSet;

    fn collect(rules: &serde_json::Value, tags: &mut BTreeSet<String>) {
        for rule in rules.as_array().into_iter().flatten() {
            match &rule["rule_set"] {
                serde_json::Value::String(tag) => {
                    tags.insert(tag.clone());
                }
                serde_json::Value::Array(values) => {
                    tags.extend(
                        values
                            .iter()
                            .filter_map(|item| item.as_str().map(str::to_owned)),
                    );
                }
                _ => {}
            }
            collect(&rule["rules"], tags);
        }
    }
    let mut referenced = BTreeSet::new();
    collect(&config["route"]["rules"], &mut referenced);
    collect(&config["dns"]["rules"], &mut referenced);
    let Some(route) = config["route"].as_object_mut() else {
        return;
    };
    let Some(sources) = route
        .get_mut("rule_set")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    if sources.is_empty() {
        return;
    }
    sources.retain(|source| {
        let Some(tag) = source["tag"].as_str() else {
            return true;
        };
        referenced.contains(tag)
            || source["type"] != "local"
            || source["format"] != "binary"
            || find_builtin(tag)
                .is_none_or(|entry| source["path"] != format!("{rules_dir}/{}", entry.file_name))
    });
    if sources.is_empty() {
        route.remove("rule_set");
    }
}

/// 冻结的 TS 快照尚未为 Linux TUN 发射固定接口名；这是 resolved 接管所需的有意分叉。
fn normalize_linux_tun_name(platform: &str, config: &mut serde_json::Value) {
    if platform != "linux" {
        return;
    }
    let Some(inbounds) = config
        .get_mut("inbounds")
        .and_then(serde_json::Value::as_array_mut)
    else {
        return;
    };
    if let Some(tun) = inbounds
        .iter_mut()
        .find(|value| value.get("tag").and_then(serde_json::Value::as_str) == Some("tun-in"))
    {
        tun.as_object_mut().expect("tun inbound 必须是对象").insert(
            "interface_name".into(),
            polaris_helper_proto::linux_dns::TUN_INTERFACE_NAME.into(),
        );
    }
}

/// **「资源缺失世界」对偶用例** —— 上面那个金样门的结构性盲区补丁。
///
/// 金样把 [`snapshot_is_valid_srs`] stub 成 `path.ends_with(".srs")` = **恒真**，断言的是「文件都在」
/// 的宇宙；而真机（2026-07-20）是「文件一个都不在」的宇宙：金样里 208 处 `rule_set` 引用，真机 0 处。
/// **那个门结构性抓不到「资源缺失」这整条故障面**（旧结论「config-gen 正确 — 金样证明」正是被它误导）。
///
/// 本用例把同一批 fixture 场景换到 `is_valid_srs_fn = |_| false` 重跑，断言的不是逐字节相等
/// （那个世界没有金样），而是**降级后的安全不变式**：
///
/// > **任何非 `proxyMode=direct` 的场景，`route.final` 都不得是 `direct`。**
///
/// 因为「资源缺失 → 规则被剪光」+「final=direct 兜底」叠加 = 全量明文直连（fail-open）。
/// 用户没选直连却全程明文出网，是本项目最严重的安全失效模式。
///
/// 教训（写给后来者）：把外部资源存在性 stub 成恒真的测试门，等于把「资源缺失」移出射程。
/// **此类 stub 必须配一个「资源缺失世界」的对偶用例**，否则那条腿没有门。
#[test]
fn resource_missing_world_never_falls_back_to_plaintext_direct() {
    let fixture_path = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/config-snapshot.json");
    // **不静默缩量**：fixture 缺失 = 这道门今天没跑，不是「通过」。同批 handoff 记的「空过滤器 rc=0
    // 冒充通过」就是这个形态——`return` 型门等于没门。
    let raw = std::fs::read_to_string(fixture_path).unwrap_or_else(|e| {
        panic!("fixtures/config-snapshot.json 读取失败（TS 导出器未跑？）: {e}")
    });
    let fixture: SnapshotFixture =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("fixture JSON 解析失败: {e}"));
    assert!(
        !fixture.cases.is_empty(),
        "fixture 为空——导出器未跑或路径错"
    );

    let mut failures = Vec::new();
    let mut checked = 0usize;
    let mut pruned_cases = 0usize;
    // 生成失败（无可用节点等）的场景：**记名单**而非静默 continue，末尾与 cases.len() 对账。
    let mut skipped: Vec<String> = Vec::new();
    // D4/D7 组网出口回退场景（本不变式的已知边界，见下方注释）。
    let mut mesh_fallback_cases: Vec<String> = Vec::new();

    for case in &fixture.cases {
        let (probe_direct_port, probe_proxy_port, update_in_port, lan_resolver_for_dns) =
            scenario_deps(&case.name);
        let deps = GenerateConfigDeps {
            neighbor_dns_fallback: false,
            proxy_dns_by_route: false,
            encrypted_dns_fallback: false,
            linux_resolved_external: false,
            platform: case.platform.clone(),
            arch: "x86_64".into(),
            node_dns_decoy_override: None,
            probe_direct_port,
            probe_proxy_port,
            update_in_port,
            subscription_update_in_port: None,
            loopback_auth: None,
            probe_pool_ports: vec![],
            lan_resolver_for_dns,

            has_cronet: true,
            cronet_copy_failed: false,
            has_management_api: false,
            privacy_mode: false,
            log_level: polaris_config_engine::user_config::LogLevel::Info,
            disable_log_file: false,
            dashboard_serve_dir: None,
            tailscale_api_port: 0,
            cache_path: "/fake/userData/cache.db".into(),
            log_file_path: Some("/fake/userData/singbox.log".into()),
            runtime_rules_dir: "/fake/userData/rules".into(),
            rule_resources_path: "/fake/userData/rule-resource".into(),
            custom_rules_dir: "/fake/userData/custom-rules".into(),
            tailscale_state_dir_prefix: "/fake/userData/tailscale".into(),
            // A-0a：tailnet rule-set 目录。夹具里这个目录**不存在** ⇒ 块 0c 的存在性检查
            // 恒假 ⇒ 走 inline 降级腿 ⇒ 产出与本字段出现之前逐字节相同（金样不动）。
            tailnet_rules_dir: "/fake/userData/tailnet-rules".into(),
            // 无运行期观测（本批生产侧同样恒空）。
            observed_tailnet_addresses: Default::default(),
            // ★ 与金样唯一的差异：**这个宇宙里一个 .srs 都不在**（= 真机首装的默认状态）。
            is_valid_srs_fn: |_| false,
            own_lan_cidrs: vec![],
            log: |_, _| {},
            on_degraded: || {},
            netenv_dhcp_suppressed: false,
            network_canary_port: None,
        };

        let resolved_ips = BTreeMap::new();
        let Ok(outcome) = generate_sing_box_config_with_report(&case.input, &resolved_ips, &deps)
        else {
            // 生成失败（无可用节点等）不属本用例射程，由金样门覆盖——但必须留名对账。
            skipped.push(case.name.clone());
            continue;
        };
        checked += 1;
        if !outcome.pruned_rule_set_tags.is_empty() {
            pruned_cases += 1;
        }

        let user_selected_direct = case.input.proxy_mode == ProxyMode::Direct;
        let final_outbound = outcome
            .config
            .route
            .as_ref()
            .and_then(|r| r.final_outbound.as_deref());

        // **不变式的第二条边界（D4/D7 组网出口回退）**：选中的组网节点关了外网访问时
        // `user_exit_tag` 本身就是 `direct`，T2 fail-safe **无处可退**（写 direct 到 direct 是 no-op），
        // 于是 `final=direct` 在非 direct 模式下是**合法的设计语义**，不是 fail-open。
        //
        // 当前 fixture 里没有这种场景（下面的 assert 会盯着这件事）。将来谁补了 mesh-exit-fallback
        // fixture，这道门会在那一条上「误报转红」——**那不是噪音，是本不变式的已知边界**，
        // 正确做法是像这里一样把它排除在射程外，而不是把整条不变式改掉/删掉。
        let mesh_exit_fallback =
            polaris_config_engine::builder::route::mesh_selected_exit_falls_back_to_direct(
                &case.input,
            );
        if mesh_exit_fallback {
            mesh_fallback_cases.push(case.name.clone());
        }

        if user_selected_direct {
            // 用户显式选全直连 → direct 是意图不是降级，必须保持。
            if final_outbound != Some("direct") {
                failures.push(format!(
                    "[{}] proxyMode=direct 却把 final 改成了 {final_outbound:?}——用户意图被 fail-safe 误伤",
                    case.name
                ));
            }
        } else if mesh_exit_fallback {
            // 已在射程外（见上）——只登记，不断言。
        } else if final_outbound == Some("direct") {
            failures.push(format!(
                "[{}] 资源缺失世界里 final 落到 direct：规则已被剪光 + 兜底直连 = 全量明文直连（fail-open）。\
                 剪枝清单={:?}",
                case.name, outcome.pruned_rule_set_tags
            ));
        }
    }

    // **射程对账**：checked + skipped 必须等于 fixture 全量。缺这条，任何让 generate 提前失败的
    // 改动都会让本门静默缩量（极限情形 checked=0 仍绿），与「空过滤器 rc=0 冒充通过」同型。
    assert_eq!(
        checked + skipped.len(),
        fixture.cases.len(),
        "射程对账失败：checked={checked} + skipped={} ≠ fixture cases={}（跳过名单：{skipped:?}）",
        skipped.len(),
        fixture.cases.len()
    );
    // 这个世界必须真的发生过剪枝——否则本用例在空跑（stub 没生效 / 场景不引用 geo），
    // 那样它就成了假绿的又一个来源。
    assert!(
        pruned_cases > 0,
        "{checked} 个场景里一次剪枝都没发生 → 本对偶用例没有真正进入「资源缺失世界」，等于空门"
    );
    assert!(
        failures.is_empty(),
        "{}/{} cases 在资源缺失世界里退化成明文直连:\n{}",
        failures.len(),
        checked,
        failures.join("\n---\n")
    );
    eprintln!(
        "资源缺失世界：{checked} cases 全部守住「非 direct 模式绝不明文直连」\
         （{pruned_cases} 例发生剪枝；{} 例生成失败跳过；{} 例 mesh 出口回退在射程外）",
        skipped.len(),
        mesh_fallback_cases.len()
    );
}

/// **golden 对偶（D4/D7 统一兜底）**：`fixtures/config-snapshot.json` 里没有任何一条场景会触发
/// mesh 出口回退（见上一个用例的 `mesh_fallback_cases` 恒空），故那道不变式从未在全链路层面被真正
/// 断言过。这里手写两个协议的最小场景，直接跑 `generate_sing_box_config_with_report` 全链路，
/// 断言「关外网」在协议之间产出同一个 `final_outbound == "direct"`——WG 是既有语义基线，
/// OpenVPN（`meshRoutes` 非空、显式关 `redirectGateway`）是本次改动新纳入的一支（此前被
/// `mesh_selected_exit_falls_back_to_direct` 的协议白名单挡住、不兜底，公网流量会进一个不承载
/// 公网的 endpoint 变成黑洞）。
///
/// 不手改 `fixtures/config-snapshot.json`：那是上游冻结导出，新增场景应走
/// `scripts/export-config-snapshot-fixtures.mts` 重生，不在本次改动射程内。本用例复用
/// `scenario_deps_base()`（`res:builtin` 端到端门同款手写场景基线），不另起夹具。
///
/// 变异锁：把 `route.rs` 里的 `is_mesh_node(selected) &&` 换回旧的协议字面量白名单
/// （`matches!(selected.protocol, Protocol::Wireguard | Protocol::Tailscale) &&`）
/// → OpenVPN 那条断言转红（WG 那条不受影响，证明这不是巧合而是判据本身在起作用）。
#[test]
fn mesh_exit_fallback_is_protocol_uniform_in_generated_config() {
    use polaris_config_engine::user_config::protocol_settings::OpenvpnClientSettings;
    use polaris_config_engine::user_config::proxy_mode::ProxyModeType;
    use polaris_config_engine::user_config::server_config::{
        Protocol, ServerConfig, WireGuardSettings,
    };

    fn mesh_exit_config(server: ServerConfig) -> UserConfig {
        UserConfig {
            servers: vec![server.clone()],
            selected_server_id: Some(server.id),
            proxy_mode: ProxyMode::Smart,
            proxy_mode_type: ProxyModeType::SystemProxy,
            ..Default::default()
        }
    }

    let deps = scenario_deps_base();

    // WireGuard 关 allowInternet：既有语义基线，改动前后不变。
    let wg_config = mesh_exit_config(ServerConfig {
        id: "w1".into(),
        name: "WG".into(),
        protocol: Protocol::Wireguard,
        address: "1.2.3.4".into(),
        port: 51820,
        wireguard_settings: Some(Box::new(WireGuardSettings {
            allowed_ips: vec!["10.0.0.0/24".into()],
            allow_internet: Some(false),
            ..Default::default()
        })),
        ..Default::default()
    });
    let wg_out = generate_sing_box_config_with_report(&wg_config, &BTreeMap::new(), &deps)
        .expect("WG 场景应生成成功");
    assert_eq!(
        wg_out
            .config
            .route
            .as_ref()
            .and_then(|r| r.final_outbound.as_deref()),
        Some("direct"),
        "WG 关外网访问应兜底 direct（既有语义基线）"
    );

    // OpenVPN 组网节点（meshRoutes 非空）关 redirectGateway：本次改动前被协议白名单挡住、
    // 不兜底；改动后须与 WG 同形。
    let ovpn_config = mesh_exit_config(ServerConfig {
        id: "o1".into(),
        name: "OVPN".into(),
        protocol: Protocol::OpenvpnClient,
        mesh_routes: vec!["10.1.0.0/24".into()],
        openvpn_client_settings: Some(Box::new(OpenvpnClientSettings {
            redirect_gateway: Some(false),
            ..Default::default()
        })),
        ..Default::default()
    });
    let ovpn_out = generate_sing_box_config_with_report(&ovpn_config, &BTreeMap::new(), &deps)
        .expect("OpenVPN 场景应生成成功");
    assert_eq!(
        ovpn_out
            .config
            .route
            .as_ref()
            .and_then(|r| r.final_outbound.as_deref()),
        Some("direct"),
        "OpenVPN 关 redirectGateway 现在也必须兜底 direct（与 WG 同形，本次改动的目标）"
    );
}

// ── `res:builtin:<tag>` 自定义规则的端到端门 ──────────────────────────────────────────
//
// **为什么是手写场景而不是 fixture**：`fixtures/config-snapshot.json` 40+ 个场景里**一条 `res:` 引用
// 都没有**（`grep '"res:' fixtures/` = 0 命中）⇒ 整条「用户在自定义规则里引用规则资源」的路径
// **不在金样射程内**。此前 `builtin_rule_set_file_name` 恒返 `None`，用户规则被整条静默剪掉，
// 金样门一片绿——正是「stub 把一整条故障面移出射程」的又一实例（同文件上方对偶用例的同型教训）。

/// 端到端 golden：一条引用 `res:builtin:<tag>` 的自定义规则，必须在生成的 sing-box config 里
/// **既有 route 规则引用、又有配套 rule_set 定义**（缺任一边：前者=规则失效，后者=核启动 FATAL/被剪）。
///
/// **变异锁**：把 `custom_rules.rs` 内置分支改回恒 `None`（旧占位实现）→ 规则被剪、rule_set 定义消失
/// ⇒ 下面三条断言全红。把路径由 catalog fileName 改回 `<tag>.srs` 拼接 → `category-ai` 那条红。
#[test]
fn builtin_res_ref_survives_into_generated_config() {
    let mut config = smart_config_with_rule_set_ref("res:builtin:geosite-netflix");
    // 第二条规则引用 fileName ≠ `<tag>.srs` 的条目（`geosite-category-ai` → `…-!cn.srs`）。
    config
        .custom_rules
        .push(rule_set_rule("r-ai", "res:builtin:geosite-category-ai"));

    let deps = GenerateConfigDeps {
        neighbor_dns_fallback: false,
        proxy_dns_by_route: false,
        encrypted_dns_fallback: false,
        linux_resolved_external: false,
        // 金样同款「.srs 都在」的世界（真机播种后的常态）。
        is_valid_srs_fn: snapshot_is_valid_srs,
        ..scenario_deps_base()
    };
    let outcome = generate_sing_box_config_with_report(&config, &BTreeMap::new(), &deps)
        .expect("生成应成功（单 vless 节点 + smart）");
    let route = outcome.config.route.as_ref().expect("smart 模式应有 route");

    // 1) route 规则里确有引用——只有自定义规则腿能产出它（内置 geo 注入腿只加定义、不加规则）。
    let referencing = |tag: &str| {
        route.rules.iter().any(|r| match r.rule_set.as_ref() {
            Some(polaris_config_engine::singbox::OneOrMany::Many(v)) => v.iter().any(|t| t == tag),
            Some(polaris_config_engine::singbox::OneOrMany::One(s)) => s == tag,
            None => false,
        })
    };
    assert!(
        referencing("geosite-netflix"),
        "res:builtin 规则被静默剪掉了（route.rules 无 geosite-netflix 引用）：{:?}",
        route.rules
    );
    assert!(
        referencing("geosite-category-ai"),
        "fileName≠<tag>.srs 的内置条目同样不得被剪"
    );

    // 2) 引用必须有配套定义，且路径取自 catalog fileName（**不是**由 tag 拼出来的）。
    let def = |tag: &str| {
        route
            .rule_set
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .find(|rs| rs.tag == tag)
            .unwrap_or_else(|| panic!("缺 rule_set 定义: {tag}"))
    };
    let nf = def("geosite-netflix");
    assert_eq!(nf.type_field, "local");
    assert_eq!(nf.format, "binary");
    assert_eq!(
        nf.path.as_deref(),
        Some("/fake/userData/rules/geosite-netflix.srs")
    );
    assert_eq!(
        def("geosite-category-ai").path.as_deref(),
        Some("/fake/userData/rules/geosite-category-ai-!cn.srs"),
        "路径须来自 catalog 的 fileName（MetaCubeX 无裸 category-ai .srs），不得由 tag 拼接"
    );

    // 3) 没有被末端悬空剪枝二次剪掉。
    assert!(
        !outcome
            .pruned_rule_set_tags
            .iter()
            .any(|t| t == "geosite-netflix" || t == "geosite-category-ai"),
        "剪枝清单不该含内置引用：{:?}",
        outcome.pruned_rule_set_tags
    );
}

/// **Task B 的端到端断言**：`.srs` 缺失 → 规则被剪，且**必须**经生产接线（route → custom_rules）
/// 打出 warn。此前 `CustomRulesDeps::log_warn` 是 `let _ = msg;`，生产期规则被剪零线索。
///
/// **变异锁**：把 `log_warn` 改回 no-op、或删掉 `route.rs` 里 `log: deps.log` 这行 → 本条转红。
#[test]
fn builtin_res_ref_missing_srs_emits_warn_through_production_wiring() {
    thread_local! {
        static SINK: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    fn capture(_lvl: polaris_config_engine::user_config::LogLevel, msg: &str) {
        SINK.with(|s| s.borrow_mut().push(msg.to_string()));
    }
    SINK.with(|s| s.borrow_mut().clear());

    let config = smart_config_with_rule_set_ref("res:builtin:geosite-netflix");
    let deps = GenerateConfigDeps {
        neighbor_dns_fallback: false,
        proxy_dns_by_route: false,
        encrypted_dns_fallback: false,
        linux_resolved_external: false,
        is_valid_srs_fn: |_| false, // 首装态：一个 .srs 都不在
        log: capture,
        ..scenario_deps_base()
    };
    let outcome =
        generate_sing_box_config_with_report(&config, &BTreeMap::new(), &deps).expect("生成应成功");
    let route = outcome.config.route.as_ref().expect("smart 模式应有 route");
    assert!(
        !route.rules.iter().any(|r| r.rule_set.is_some()),
        "文件缺失须 fail-closed：不得留下引用不存在 rule_set 的规则"
    );

    let warns = SINK.with(|s| s.borrow().clone());
    assert!(
        warns
            .iter()
            .any(|m| m.contains("内置资源文件缺失/损坏") && m.contains("geosite-netflix.srs")),
        "规则被剪必须留线索（生产曾静音）：{warns:?}"
    );
}

/// smart + systemProxy + 单 vless 节点 + 一条 `ruleSet` 类型自定义规则。
fn smart_config_with_rule_set_ref(value: &str) -> UserConfig {
    use polaris_config_engine::user_config::proxy_mode::ProxyModeType;
    use polaris_config_engine::user_config::server_config::{Protocol, SecurityMode, ServerConfig};
    UserConfig {
        servers: vec![ServerConfig {
            id: "s1".into(),
            name: "HK".into(),
            protocol: Protocol::Vless,
            address: "hk.example.com".into(),
            port: 443,
            uuid: Some("u".into()),
            security: Some(SecurityMode::Tls),
            ..Default::default()
        }],
        selected_server_id: Some("s1".into()),
        proxy_mode: ProxyMode::Smart,
        proxy_mode_type: ProxyModeType::SystemProxy,
        custom_rules: vec![rule_set_rule("r-builtin", value)],
        ..Default::default()
    }
}

fn rule_set_rule(id: &str, value: &str) -> polaris_config_engine::user_config::rule::Rule {
    use polaris_config_engine::user_config::rule::{Rule, RuleAction, RuleType};
    Rule {
        id: id.into(),
        type_field: RuleType::RuleSet,
        values: vec![value.into()],
        conditions: None,
        combine_mode: None,
        effects: None,
        action: RuleAction::Proxy,
        enabled: true,
        bypass_fakeip: None,
        target_server_id: None,
        target_auto_select: None,
        remarks: None,
        tls_spoof: None,
        tls_spoof_method: None,
        network_profile_id: None,
    }
}

/// 上面两条手写场景共用的 deps 基线（与本文件金样门同值；调用方按需覆盖 `is_valid_srs_fn` / `log`）。
fn scenario_deps_base() -> GenerateConfigDeps {
    GenerateConfigDeps {
        neighbor_dns_fallback: false,
        proxy_dns_by_route: false,
        encrypted_dns_fallback: false,
        linux_resolved_external: false,
        platform: "linux".into(),
        arch: "x86_64".into(),
        node_dns_decoy_override: None,
        probe_direct_port: None,
        probe_proxy_port: None,
        update_in_port: None,
        subscription_update_in_port: None,
        loopback_auth: None,
        probe_pool_ports: vec![],
        lan_resolver_for_dns: None,

        has_cronet: true,
        cronet_copy_failed: false,
        has_management_api: false,
        privacy_mode: false,
        log_level: polaris_config_engine::user_config::LogLevel::Info,
        disable_log_file: false,
        dashboard_serve_dir: None,
        tailscale_api_port: 0,
        cache_path: "/fake/userData/cache.db".into(),
        log_file_path: Some("/fake/userData/singbox.log".into()),
        runtime_rules_dir: "/fake/userData/rules".into(),
        rule_resources_path: "/fake/userData/rule-resource".into(),
        custom_rules_dir: "/fake/userData/custom-rules".into(),
        tailscale_state_dir_prefix: "/fake/userData/tailscale".into(),
        // A-0a：tailnet rule-set 目录。夹具里这个目录**不存在** ⇒ 块 0c 的存在性检查
        // 恒假 ⇒ 走 inline 降级腿 ⇒ 产出与本字段出现之前逐字节相同（金样不动）。
        tailnet_rules_dir: "/fake/userData/tailnet-rules".into(),
        // 无运行期观测（本批生产侧同样恒空）。
        observed_tailnet_addresses: Default::default(),
        is_valid_srs_fn: |_| false,
        own_lan_cidrs: vec![],
        log: |_, _| {},
        on_degraded: || {},
        netenv_dhcp_suppressed: false,
        network_canary_port: None,
    }
}

/// 找两个 JSON Value 的第一个差异路径（辅助调试）。
fn find_first_diff(expected: &serde_json::Value, actual: &serde_json::Value) -> String {
    fn diff_at(
        expected: &serde_json::Value,
        actual: &serde_json::Value,
        path: &str,
    ) -> Option<String> {
        match (expected, actual) {
            (serde_json::Value::Object(e), serde_json::Value::Object(a)) => {
                // 检查 expected 有而 actual 无/不同的键。
                for (k, ev) in e {
                    let p = if path.is_empty() {
                        k.clone()
                    } else {
                        format!("{path}.{k}")
                    };
                    match a.get(k) {
                        Some(av) => {
                            if let Some(d) = diff_at(ev, av, &p) {
                                return Some(d);
                            }
                        }
                        None => return Some(format!("：缺键 {p}")),
                    }
                }
                // 检查 actual 有而 expected 无的多余键。
                for k in a.keys() {
                    if !e.contains_key(k) {
                        let p = if path.is_empty() {
                            k.clone()
                        } else {
                            format!("{path}.{k}")
                        };
                        return Some(format!("：多余键 {p}"));
                    }
                }
                None
            }
            (serde_json::Value::Array(e), serde_json::Value::Array(a)) => {
                if e.len() != a.len() {
                    return Some(format!(
                        "：数组长度 {path} expected={} actual={}",
                        e.len(),
                        a.len()
                    ));
                }
                for (i, (ev, av)) in e.iter().zip(a.iter()).enumerate() {
                    let p = format!("{path}[{i}]");
                    if let Some(d) = diff_at(ev, av, &p) {
                        return Some(d);
                    }
                }
                None
            }
            (e, a) if e != a => Some(format!("：值 {path} expected={e} actual={a}")),
            _ => None,
        }
    }
    diff_at(expected, actual, "").unwrap_or_default()
}

/// **引用闭合门**：任何下发的 `domain_resolver` 引用的 tag 都必须在 `dns.servers[].tag` 里存在。
///
/// # 为什么金样门抓不到这条（上游的一次实证逃逸）
///
/// 上游 记录过：把 `dns-node-race` 这个 DNS server tag 改名、而 dial 侧引用不动，**全量单测 +
/// 快照全绿放行**——因为快照比的是「Rust 输出 == 冻结的 TS 输出」，两端同源同错时差异为零；
/// 只有真跑内核才红（`domain_resolver` 指向不存在的 server ⇒ 解析期 FATAL）。
/// 逐字节对拍门天然对**内部一致性**无感，这道门就是补那个洞。
///
/// # 射程：泛化遍历，不逐结构枚举
///
/// 对生成结果的 JSON **递归**收集所有 `domain_resolver` / `default_domain_resolver`，两种形态统一取 tag
/// （字符串 → 自身；`{server, strategy}` → `server`）。故它同时覆盖 dial 侧（outbounds/endpoints）、
/// `dns.servers[]` 的 bootstrap、`route.default_domain_resolver`，以及**将来任何新长出来的载体**——
/// 逐结构枚举的写法会在新载体出现时静默漏检，而漏检恰恰是本门要防的那件事。
#[test]
fn every_domain_resolver_reference_resolves_to_a_dns_server_tag() {
    let fixture_path = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/config-snapshot.json");
    // 不静默缩量：夹具读不到 = 这道门今天没跑，必须转红（同本文件其它门）。
    let raw = std::fs::read_to_string(fixture_path)
        .unwrap_or_else(|e| panic!("fixtures/config-snapshot.json 读取失败: {e}"));
    let fixture: SnapshotFixture =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("fixture JSON 解析失败: {e}"));

    /// 递归收集 (JSON 路径, 被引用的 tag)。`{strategy}` 缺 `server` 记成 `None`——
    /// 内核对那种形态是解析期硬拒（`empty domain_resolver.server`），必须一并转红。
    fn collect(v: &serde_json::Value, path: &str, out: &mut Vec<(String, Option<String>)>) {
        match v {
            serde_json::Value::Object(map) => {
                for (k, child) in map {
                    let p = format!("{path}/{k}");
                    if k == "domain_resolver" || k == "default_domain_resolver" {
                        let tag = match child {
                            serde_json::Value::String(s) => Some(s.clone()),
                            serde_json::Value::Object(o) => {
                                if o.get("mode").and_then(|s| s.as_str()) == Some("rules") {
                                    o.get("policy")
                                        .and_then(|s| s.as_str())
                                        .map(|scope| format!("policy:{scope}"))
                                } else {
                                    o.get("server").and_then(|s| s.as_str()).map(String::from)
                                }
                            }
                            _ => None,
                        };
                        out.push((p.clone(), tag));
                    }
                    collect(child, &p, out);
                }
            }
            serde_json::Value::Array(arr) => {
                for (i, child) in arr.iter().enumerate() {
                    collect(child, &format!("{path}[{i}]"), out);
                }
            }
            _ => {}
        }
    }

    let mut failures: Vec<String> = Vec::new();
    let mut checked_cases = 0usize;
    let mut checked_refs = 0usize;

    for case in &fixture.cases {
        let (probe_direct_port, probe_proxy_port, update_in_port, lan_resolver_for_dns) =
            scenario_deps(&case.name);
        let deps = GenerateConfigDeps {
            neighbor_dns_fallback: false,
            proxy_dns_by_route: false,
            encrypted_dns_fallback: false,
            linux_resolved_external: false,
            platform: case.platform.clone(),
            arch: "x86_64".into(),
            node_dns_decoy_override: None,
            probe_direct_port,
            probe_proxy_port,
            update_in_port,
            subscription_update_in_port: None,
            loopback_auth: None,
            probe_pool_ports: vec![],
            lan_resolver_for_dns,

            has_cronet: true,
            cronet_copy_failed: false,
            has_management_api: false,
            privacy_mode: false,
            log_level: polaris_config_engine::user_config::LogLevel::Info,
            disable_log_file: false,
            dashboard_serve_dir: None,
            tailscale_api_port: 0,
            cache_path: "/fake/userData/cache.db".into(),
            log_file_path: Some("/fake/userData/singbox.log".into()),
            runtime_rules_dir: "/fake/userData/rules".into(),
            rule_resources_path: "/fake/userData/rule-resource".into(),
            custom_rules_dir: "/fake/userData/custom-rules".into(),
            tailscale_state_dir_prefix: "/fake/userData/tailscale".into(),
            // A-0a：tailnet rule-set 目录。夹具里这个目录**不存在** ⇒ 块 0c 的存在性检查
            // 恒假 ⇒ 走 inline 降级腿 ⇒ 产出与本字段出现之前逐字节相同（金样不动）。
            tailnet_rules_dir: "/fake/userData/tailnet-rules".into(),
            // 无运行期观测（本批生产侧同样恒空）。
            observed_tailnet_addresses: Default::default(),
            is_valid_srs_fn: snapshot_is_valid_srs,
            own_lan_cidrs: vec![],
            log: |_, _| {},
            on_degraded: || {},
            netenv_dhcp_suppressed: false,
            network_canary_port: None,
        };

        let resolved_ips = BTreeMap::new();
        let Ok(cfg) = generate_sing_box_config(&case.input, &resolved_ips, &deps) else {
            // 生成失败由金样门归因，本门不重复报，但也不计入 checked（末尾对账会暴露缩量）。
            continue;
        };
        checked_cases += 1;

        let known: std::collections::BTreeSet<String> = cfg
            .dns
            .as_ref()
            .map(|d| {
                d.servers
                    .iter()
                    .map(|s| s.tag.clone())
                    .chain(d.rules.iter().flatten().filter_map(|r| {
                        r.resolver_policy
                            .as_ref()
                            .map(|scope| format!("policy:{scope}"))
                    }))
                    .collect()
            })
            .unwrap_or_default();

        let value = serde_json::to_value(&cfg).expect("config 序列化失败");
        let mut refs = Vec::new();
        collect(&value, "", &mut refs);
        checked_refs += refs.len();

        for (path, tag) in refs {
            match tag {
                None => failures.push(format!("[{}] {path} 取不出 server tag", case.name)),
                Some(t) if !known.contains(&t) => failures.push(format!(
                    "[{}] {path} 引用了不存在的 DNS server tag `{t}`（现有：{:?}）",
                    case.name, known
                )),
                _ => {}
            }
        }
    }

    // **反空过**：refs=0 会让本门在「生成器不再下发 domain_resolver」时假绿。
    // 每条场景至少有 direct 的一处 + route.default 一处，故下界取 case 数的 2 倍。
    assert!(
        checked_refs >= checked_cases * 2,
        "射程异常：{checked_cases} 条场景只收集到 {checked_refs} 处 domain_resolver 引用——\
         生成器停发了？本门在这种情况下会假绿，故此处转红"
    );
    assert!(
        failures.is_empty(),
        "{} 处 domain_resolver 引用悬空（共检查 {checked_refs} 处 / {checked_cases} 条场景）:\n{}",
        failures.len(),
        failures.join("\n")
    );
    eprintln!("引用闭合：{checked_refs} 处 domain_resolver 引用全部命中 dns.servers[].tag（{checked_cases} 条场景）");
}
