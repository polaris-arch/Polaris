//! 🔴 **随包核里任意一个平台的 `GOOS` / `GOARCH` / `CGO_ENABLED` 变了，或少了本仓要用的 build tag，
//! 本门就红**。核多编入别的 tag 不影响本仓，不判。
//!
//! # 为什么需要这一道
//!
//! 本仓下发的配置里，有整整一批字段的可用性**不由配置决定，由核编译时的 build tag 决定**：
//!
//! | tag | 没了会怎样 | 本仓的消费点 |
//! |---|---|---|
//! | `with_quic` | hysteria2 / tuic / QUIC 传输整片被拒 | `singbox/outbound.rs` |
//! | `with_utls` | `tls.utls` 指纹字段被拒 | `singbox/outbound.rs` |
//! | `with_wireguard` / `with_tailscale` | 对应 endpoint 起不来 | `singbox/endpoint.rs` |
//! | `with_naive_outbound` | naive 出站被拒 | `singbox/outbound.rs` |
//! | `with_dhcp` | `dhcp` DNS 服务器被拒 | `builder/dns.rs` |
//! | `with_openvpn` / `with_openconnect` | 对应 endpoint 被拒 | `singbox/endpoint.rs` |
//! | `with_clash_api` | 面板 / 外部控制器整块失效 | `singbox/config.rs` |
//! | `tfogo_checklinkname0` | Windows 上开了 TCP Fast Open 的节点连不上 | 订阅导入的 `tcp_fast_open` |
//! | `with_purego`（仅 linux / windows） | `CGO_ENABLED=0` 时 naive 出站没有实现 | `singbox/outbound.rs` |
//!
//! `with_gvisor` 不在其中：1.15.0-alpha.7 起它只门控 sing-tun 已弃用的 `gvisor` / `mixed` TUN 栈，
//! 本仓不下发 `stack`。
//!
//! 关键在于**这件事是逐平台的**：官方发布矩阵完全可能只在某一个 GOOS 上改 tag 集。
//! 而 `core_schema_surface` 读的是**本机那一个平台**的二进制 ⇒
//! 在 Linux 开发机上、在 CI 的 ubuntu 腿上，
//! 「mac 那份核这一版没编 `with_tailscale`」是**结构性看不见**的：
//! 生成的配置一字节不变、`sing-box check` 在 Linux 上照样 rc=0、全仓单测照样全绿，
//! 直到 mac 用户点开一个 Tailscale 节点。
//!
//! 本门把四份核**一起**读，且判据是纯字节扫描（见下），故在任意宿主上都能把四个平台都看一遍。
//!
//! # 射程（自曝，别把绿读大）
//!
//! - tag 只说明「这块代码**编进来了**」，不说明「它真的能用」。运行期能力仍由起核时的
//!   `sing-box check`（`runtime/proxy::generate_and_gate`）负责。
//! - 发布合同 `release-contract.json` 已经逐字节钉住了每个平台的压缩包 ⇒
//!   tag 集**不可能在不动 sha 的情况下漂移**。所以本门只在**换核 bump 那一刻**才有机会红 ——
//!   那正是它存在的意义（与 `core_schema_surface` 同一套「换核即自曝」）。
//! - 盘上缺哪个平台就少看哪个平台；`POLARIS_REQUIRE_KERNEL_GATE=1` 时四份缺一即红
//!   （打包腿的 `node scripts/fetch-core.mjs` **不传 `--platform` = 全平台**，四份必然在盘上）。
//! - 🔴 「跳过」是静默的：下面那句 `eprintln!` 归 libtest 捕获，只在失败时回放。
//!   `ci.yml` 的 ubuntu 腿不拉核 ⇒ 本门在那边恒为空跑。真正的执行只在打包腿。
//!
//! # 没有「重生夹具」这条路，是有意的
//!
//! 期望值是本仓的消费面，不是核的现状：只在本仓开始或停止使用某个能力时改下面的表，换核不用改。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[path = "support/core_locator.rs"]
mod core_locator;

use core_locator::{present_cores, require_all_present, CoreBuild};

/// 缺核信息里用来说明「是哪道门没跑全」的名字。
const GATE_NAME: &str = "构建面矩阵门未完整执行";

/// 四平台都必须编入的 build tag（排序）：本仓会下发对应配置，理由见模块头的表。
const REQUIRED_TAGS: &[&str] = &[
    "tfogo_checklinkname0",
    "with_clash_api",
    "with_dhcp",
    "with_naive_outbound",
    "with_openconnect",
    "with_openvpn",
    "with_ikev2",
    "with_quic",
    "with_tailscale",
    "with_utls",
    "with_wireguard",
];

impl CoreBuild {
    fn required_tags(&self) -> BTreeSet<String> {
        REQUIRED_TAGS
            .iter()
            .chain(self.extra_tags)
            .map(|s| (*s).to_owned())
            .collect()
    }
}

/// 把 Go 二进制内嵌 buildinfo 的 `build` 设置区**一趟扫完**建成表。
///
/// 设置区是纯文本、制表符分隔、换行结尾，形如：
/// `build\tGOOS=linux\nbuild\t-tags=with_quic,with_utls\n`
///
/// 不走 `go version -m`：CI 的 Rust 腿**没有 Go 工具链**（`ci.yml` 开头明载），
/// 挂一个本机有、CI 没有的外部命令等于把本门在 CI 上变成静默跳过。
///
/// 为什么一趟扫完而不是「每个键各扫一次」：随包核单份 ~50MB，逐键朴素子串搜索实测
/// 四份核共 14s；本实现每轮把游标推过已匹配位置 ⇒ 全程线性，同样四份 ~3s。
///
/// - 前缀 `build\t` 是判据的一部分 ⇒ 二进制里裸出现的 `GOOS=` 不会被收进来。
/// - 值到第一个 `\t` / `\n` / `\0` 为止；**截断的记录整条丢弃**，不留半截值。
/// - 同名键先到先得（buildinfo 里每个键只出现一次；重复即异常输入，取第一条更稳）。
fn build_settings(bin: &[u8]) -> BTreeMap<String, String> {
    const PREFIX: &[u8] = b"build\t";
    let mut out = BTreeMap::new();
    let mut cursor = 0usize;
    while cursor < bin.len() {
        let Some(off) = bin[cursor..]
            .windows(PREFIX.len())
            .position(|w| w == PREFIX)
        else {
            break;
        };
        let start = cursor + off + PREFIX.len();
        let rest = &bin[start..];
        let Some(end) = rest.iter().position(|b| matches!(*b, b'\t' | b'\n' | 0)) else {
            break; // 记录被截断：不收，也没有后续可扫
        };
        if let Ok(record) = std::str::from_utf8(&rest[..end]) {
            if let Some((k, v)) = record.split_once('=') {
                out.entry(k.to_owned()).or_insert_with(|| v.to_owned());
            }
        }
        cursor = start + end;
    }
    out
}

/// build tag 集。**顺序无关**：官方 windows 资产的 `-tags` 顺序与其余三份不同
/// （`with_purego` 的位置不一样），按序列比会得到一条纯噪音的红。
fn tag_set(settings: &BTreeMap<String, String>) -> BTreeSet<String> {
    settings
        .get("-tags")
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// 一份核的 buildinfo 设置表（字节读完即弃，不驻留 ~50MB×4）。
fn build_settings_of(path: &Path) -> BTreeMap<String, String> {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("读不到 {}: {e}", path.display()));
    build_settings(&bytes)
}

#[test]
fn every_bundled_core_matches_its_pinned_build_face() {
    let present = present_cores();
    let complete = require_all_present(&present, GATE_NAME);
    if present.is_empty() {
        eprintln!(
            "⚠ 跳过构建面矩阵门：盘上一份随包核都没有（`.gitignore` 的 /resources/*）。\
             跑 `node scripts/fetch-core.mjs` 后本门自动生效。"
        );
        return;
    }
    if !complete {
        eprintln!("⚠ 构建面矩阵门只看到部分平台，未覆盖的平台本轮没有被检查。");
    }

    for (core, path) in &present {
        let settings = build_settings_of(path);
        // GOOS 在任何 Go 二进制里都必然存在 ⇒ 拿它当**提取器活性探针**。
        // 提不出来 = 门失效（Go 换了 buildinfo 编码 / 核被 strip / 拿到的不是 Go 二进制），
        // 必须红而不是静静把它当成「没有 tag」。
        let goos = settings.get("GOOS").unwrap_or_else(|| {
            panic!(
                "在 {} 里提不到 `build\\tGOOS=` —— 本门已失效（不是「构建面没变」），先修门再谈结论",
                core.rel
            )
        });
        assert_eq!(
            goos, core.goos,
            "{}: GOOS 变了（{} → {goos}）—— 这一格拿到的不是它该是的那个平台的核",
            core.key, core.goos
        );

        let goarch = settings.get("GOARCH").map(String::as_str).unwrap_or("");
        assert_eq!(
            goarch, core.goarch,
            "{}: GOARCH 变了（{} → {goarch}）",
            core.key, core.goarch
        );

        let cgo = settings
            .get("CGO_ENABLED")
            .map(String::as_str)
            .unwrap_or("");
        assert_eq!(
            cgo, core.cgo,
            "{}: CGO_ENABLED 变了（{} → {cgo}）。darwin 侧靠 cgo，\
             linux/win 侧靠 purego —— 这一格翻转会连带改 build tag 的有效分支",
            core.key, core.cgo
        );

        let actual = tag_set(&settings);
        let required = core.required_tags();
        let missing: Vec<&str> = required.difference(&actual).map(String::as_str).collect();
        assert!(
            missing.is_empty(),
            "\n{} 这一份随包核少了本仓要用的 build tag：{}\n\
             tag 决定的是「这块代码编没编进来」，配置侧完全看不出来：\
             生成的配置一字节不变、本机那个平台的 `sing-box check` 照样 rc=0，\
             而对应平台的用户会在点开某类节点时才发现它不认。\n\
             ⇒ 对着模块头那张表看它在本仓的消费点，再决定换核还是停用该能力。\n",
            core.key,
            missing.join(", "),
        );
    }
}

/// 正向对照：证明提取器真的会「提不到」和「提错不了」，否则上面那条可能只是碰巧绿。
#[test]
fn the_extractor_has_teeth() {
    let ok = build_settings(
        b"...\0build\tGOOS=darwin\nbuild\t-tags=with_quic,with_utls\nbuild\tCGO_ENABLED=1\n",
    );
    assert_eq!(ok.get("GOOS").map(String::as_str), Some("darwin"));
    assert_eq!(ok.get("CGO_ENABLED").map(String::as_str), Some("1"));
    assert_eq!(
        tag_set(&ok),
        ["with_quic", "with_utls"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<BTreeSet<_>>()
    );

    // 只收 `build\t` 打头的记录：光有 `GOOS=` 不算（否则二进制里任何裸文本都能污染判据）
    assert!(build_settings(b"GOOS=linux\nCGO_ENABLED=9\n").is_empty());

    // 键名精确：`-tagsx` 不会被当成 `-tags`
    assert!(tag_set(&build_settings(b"build\t-tagsx=nope\n")).is_empty());

    // 截断（值后既无分隔符也无 NUL）→ 整条丢弃，不留半截值
    assert!(build_settings(b"build\tGOOS=linu").is_empty());

    // 提不到 `-tags` → 空集（不是 panic）：那一格由 GOOS 探针负责区分「门坏了」与「真没 tag」
    assert!(tag_set(&build_settings(b"build\tGOOS=linux\n")).is_empty());

    // 顺序无关：windows 资产的 -tags 顺序与其余三份不同
    let reordered = build_settings(b"build\t-tags=with_utls,with_quic\n");
    assert_eq!(tag_set(&ok), tag_set(&reordered));
}
