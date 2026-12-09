//! 内置 geo 规则集播种（上游 `src/main/services/builtin-geo-rulesets.ts:174 seedBuiltinRuleSets` 移植）。
//!
//! **为什么必须有它**：`config-engine/src/user_config/builtin_geo_rulesets.rs:4` 注明「FS I/O
//! （seedBuiltinRuleSets）属运行时层」——而运行时层此前从未实现。后果是
//! `runtime_rules_dir`（`<userData>/rules`）永远为空 → `route.rs` 的 `is_valid_srs_fn` 恒 false →
//! 一个 `rule_set` 都不注入 → fail-closed 剪枝把全部 geo 规则整条剪掉。真机 2026-07-20 的
//! 「全量明文直连」正是这条链的终点：**上游 中不可达的降级分支，在 Polaris 是 100% 命中的默认路径。**
//!
//! 语义（逐条对齐 上游）：
//! - **seed-if-missing-or-invalid**：dest 已存在且 SRS 魔数有效 → 跳过（幂等；两个调用点可重叠，
//!   跳过同时也避免与并发的另一轮 seed 争抢同一个 dest）。
//! - **出厂态刷新**（[`SeedOptions::refresh_out_of_box`]，**仅启动时**）：dest 有效但与随包文件大小
//!   不一致，且该 tag 无网络更新记录（`config.builtinGeoMeta[tag].updatedAt` 缺失 = 出厂态）→
//!   刷新为新出厂版。移植 上游 `builtin-geo-rulesets.ts:170-186`，那里明记这条正是
//!   「seed-if-missing 后出厂态用户跨升级冻结在首装版」的回归修复。已配置且实际依赖的副本
//!   留给已有完整性检查和资源更新处理，长度变化不能证明旧副本是健康的工厂版。
//! - **校验 src**：只校验 dest 会把损坏的随包文件（404/空文件污染打包）原样种进运行时目录，
//!   之后 route builder 照样判无效 → 白种一场。坏 src 留给网络更新兜底。
//! - **原子写**：copy 到 tmp 再 `rename`。半写文件被 TUN 特权核读到 = `initialize rule-set` FATAL。
//! - **单项失败不阻断其余项**：best-effort，下次启动 / 下次起核再试。
//!
//! **目录边界（别误读成同一个目录）**：本模块**只**写 `<userData>/rules/`。用户经「规则资源」页
//! 下载的副本落在**另一个**目录 `<userData>/rule-resource/`（`commands/rules.rs`
//! `rule_resources_download`），由 route builder 的 `add_local_geo_rule_set` 读取——内置 tag 在
//! `<userData>/rules/` 缺失时也会回落到那里（`builder/route.rs` 的内置注入腿），故「下载后恢复」
//! 这条用户指引对内置 tag 同样成立。本模块不碰 `rule-resource/`。
//!
//! 调用点两处（对齐 上游 `index.ts:1834` + `ProxyManager.ts:6375`）：应用启动时 + **每次起核前**。

use std::collections::BTreeSet;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use polaris_config_engine::builder::generate::implicit_builtin_rule_tags;
use polaris_config_engine::user_config::builtin_geo_rulesets::{
    builtin_geo_rulesets, builtin_id_for, find_builtin, is_valid_srs_file,
};
use polaris_config_engine::user_config::region_routing::smart_baseline_geo_tags;
use polaris_config_engine::user_config::rule::{resource_file_usable, RuleResourceFormat};
use polaris_config_engine::user_config::{
    enumerate_resource_refs, rule_conditions, ProxyMode, RefScanInput, UserConfig,
};

/// tmp 文件名去重计数器（同进程内并发 seed 不撞名）。上游 `seedCounter`。
static SEED_COUNTER: AtomicU64 = AtomicU64::new(0);

/// tmp 文件名中段（`<file>.srs.seed-<pid>-<seq>`）；清扫腿与命名腿共用，防两处漂移。
const TMP_MARK: &str = ".seed-";

/// 播种选项。默认 = 「只补缺失」（起核前那次调用的语义）。
#[derive(Debug, Clone, Default)]
pub struct SeedOptions {
    /// 已**网络更新过**的内置 tag（`config.builtinGeoMeta[tag].updatedAt` 存在）。
    /// 这些副本不是出厂态 ⇒ **永不**被随包出厂版刷新（只在损坏/缺失时才重播）。
    pub network_updated_tags: BTreeSet<String>,
    /// 出厂态刷新开关。**仅启动时传 true**：此刻无并发的规则资源更新，刷新落地无竞态；
    /// 运行中（起核前）那次只做「缺失补种」，不与并发更新争抢。
    pub refresh_out_of_box: bool,
    /// 已初始化配置当前依赖的内置资源。保留原件供 Core 检查，缺失时走重置流程。
    pub required_tags: BTreeSet<String>,
}

/// 单次播种结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeedReport {
    /// 本次真正落盘的文件名（已存在且有效的不计入）。
    pub seeded: Vec<String>,
    /// 本次因**出厂态刷新**被覆盖的文件名（`seeded` 的子集语义：也在 `seeded` 里）。
    pub refreshed: Vec<String>,
    /// 播种后仍无可用本地副本的 tag，包括留待重置的依赖。
    ///
    /// **刷新失败不计入**：旧副本仍可供规则使用。
    pub still_missing: Vec<String>,
}

/// 本轮要对某个 tag 做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SeedReason {
    /// dest 缺失 / 损坏 → 必种。失败即 `still_missing`。
    Missing,
    /// dest 有效但是旧出厂版 → 刷新。失败无害（旧副本仍可用）。
    Refresh,
}

/// 把随包 `.srs` 播种到运行时 rules 目录（seed-if-missing-or-invalid + 出厂态刷新 + 原子 tmp→rename）。
///
/// 纯 FS、可注入两个目录 ⇒ 单测用临时目录即可覆盖全部分支，不碰宿主真实数据。
pub fn seed_builtin_rule_sets(
    bundled_dir: &Path,
    runtime_dir: &Path,
    opts: &SeedOptions,
) -> SeedReport {
    let mut report = SeedReport::default();
    // 目录建不出来（权限/只读卷）→ 整轮无从落盘，但仍要如实报告「全部仍缺失」，不静默返回空。
    let dir_ok = std::fs::create_dir_all(runtime_dir).is_ok();
    if dir_ok {
        sweep_stale_tmp(runtime_dir);
    }
    for b in builtin_geo_rulesets() {
        let dest = runtime_dir.join(&b.file_name);
        let src = bundled_dir.join(&b.file_name);
        if opts.required_tags.contains(&b.tag) {
            if !resource_file_usable(&dest, RuleResourceFormat::Binary) {
                report.still_missing.push(b.tag);
            }
            continue;
        }
        let Some(reason) = seed_reason(&src, &dest, &b.tag, opts) else {
            continue;
        };
        if dir_ok && seed_one(&src, &dest, reason == SeedReason::Refresh) {
            report.seeded.push(b.file_name.clone());
            if reason == SeedReason::Refresh {
                report.refreshed.push(b.file_name.clone());
            }
            continue;
        }
        // 刷新失败 ⇒ dest 仍是有效（只是旧的）副本，规则照样注入 ⇒ **不是** still_missing。
        if reason == SeedReason::Missing {
            report.still_missing.push(b.tag.clone());
        }
    }
    report
}

/// 单个 tag 的动作判定（纯判定，便于单测直接锁语义）。`None` = 本轮什么都不做。
fn seed_reason(src: &Path, dest: &Path, tag: &str, opts: &SeedOptions) -> Option<SeedReason> {
    if !is_valid_srs_file(dest) {
        return Some(SeedReason::Missing);
    }
    // 出厂态刷新：仅启动时 + 该 tag 无网络更新记录 + 随包与运行时大小不一致（= app 升级换了出厂数据）。
    // stat 失败不强制刷新（读不到就别动已有的有效副本），与 上游的 try/catch → keep null 同义。
    if opts.refresh_out_of_box && !opts.network_updated_tags.contains(tag) {
        let sizes = std::fs::metadata(src)
            .and_then(|s| std::fs::metadata(dest).map(|d| (s.len(), d.len())))
            .ok();
        if let Some((src_len, dest_len)) = sizes {
            if src_len != dest_len {
                return Some(SeedReason::Refresh);
            }
        }
    }
    None
}

/// 清扫**历史残留** tmp：进程在 `copy` 与 `rename` 之间被杀 → `<file>.srs.seed-<pid>-<n>` 永久残留
/// （单文件最大 157KB，全仓此前无任何代码清理）。
///
/// **只删 pid ≠ 本进程的残留**：本模块有两个调用点（启动 / 每次起核前），同进程内可重叠，
/// 删掉对方在途的 tmp 会让它的 `rename` 失败 → 假的 `still_missing`。
/// 代价：pid 回卷后与本进程撞号的历史残留会被跳过（下次换 pid 的运行清掉），不值得为它引入锁。
fn sweep_stale_tmp(runtime_dir: &Path) {
    let mine = format!("{TMP_MARK}{}-", std::process::id());
    let Ok(entries) = std::fs::read_dir(runtime_dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.contains(TMP_MARK) && !name.contains(&mine) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// 单个文件播种。返回「落盘后 dest 确有有效副本」。
///
/// `overwrite_valid_dest` = 出厂态刷新腿（dest 本就有效，覆盖是目的）。
fn seed_one(src: &Path, dest: &Path, overwrite_valid_dest: bool) -> bool {
    // src 缺失 / 损坏 → 不种（种坏文件 = 制造一个 route builder 判无效的悬空引用，白费且掩盖真因）。
    if !is_valid_srs_file(src) {
        return false;
    }
    let seq = SEED_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = dest.with_file_name(format!(
        "{}{TMP_MARK}{}-{seq}",
        dest.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    if std::fs::copy(src, &tmp).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    // 落地前复查（**只在补缺失腿**）：本模块两个调用点可重叠，期间另一轮 seed 可能已把同一个 dest
    // 种好 → 放弃覆盖，省一次无谓的 rename。刷新腿必须跳过这一步：那里 dest 本来就是有效的旧版。
    if !overwrite_valid_dest && is_valid_srs_file(dest) {
        let _ = std::fs::remove_file(&tmp);
        return true;
    }
    if std::fs::rename(&tmp, dest).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    true
}

/// 随包 `resources/data/` 目录的候选清单（解析腿与失败日志共用同一份 ⇒ 日志里列的就是真试过的）。
///
/// 复用 [`bundle_resource_candidates`](crate::runtime::proxy::bundle_resource_candidates) 的布局知识
/// ——macOS `.app` 的 `_up_` 段等坑已在那里钉死过一次，不另写第二份（写第二份就是等它漂移）。
/// 以 `"data"` 作平台子目录、空文件名 ⇒ 候选即目录本身。
///
/// **release 剔除源码仓候选**（`CARGO_MANIFEST_DIR/../resources`）：打包配方是「把仓库 rsync 到打包机
/// 再把 `.app` 装进同机 `/Applications`」，于是源码仓候选在**打包机上真实存在**。留着它，即便随包
/// `.app` 里一个 `.srs` 都没有，播种也会经这条腿从源码仓成功 —— 验证者看到 28 个 `.srs` 判「打包态 OK」，
/// 而没有仓库的终端用户拿到零 `.srs`。这正是「打包态验证假绿」的产地，故只在 debug（开发态）保留。
#[cfg(not(target_os = "android"))]
fn bundled_data_candidates() -> Vec<PathBuf> {
    let exe = std::env::current_exe().ok();
    let manifest = crate::runtime::proxy::dev_manifest_dir();
    bundled_data_candidates_for(
        exe.as_deref().and_then(Path::parent),
        manifest,
        !cfg!(debug_assertions),
    )
}

#[cfg(not(target_os = "android"))]
fn bundled_data_candidates_for(
    exe_dir: Option<&Path>,
    manifest: Option<&Path>,
    is_release: bool,
) -> Vec<PathBuf> {
    let candidates =
        crate::runtime::proxy::bundle_resource_candidates(exe_dir, manifest, &["data"], "");
    // `cfg!` 在测试构建里恒为 debug ⇒ 剔除腿在原地写死就**永远测不到**。抽成取显式布尔的纯函数，
    // 让 release 那条语义有门（`drops_repo_candidate_only_in_release`）。
    //
    // 与 `dev_manifest_dir()` 的 `None` **重复守一次是刻意的**：那条断的是「候选压根不生成」，
    // 这条断的是「万一生成了也不许留」。判据不同、失效方式不同，任一独立成立即可，
    // 而这个纯函数的门（`drops_repo_candidate_only_in_release`）不受构型影响，永远测得到。
    filter_repo_candidate(candidates, manifest, is_release)
}

#[cfg(any(target_os = "android", test))]
fn android_bundled_data_dir(config_dir: &Path) -> Option<PathBuf> {
    // Tauri app_config_dir = Context.dataDir; config_dir adds "polaris".
    // BundledRules.prepare materializes the APK assets before the Rust entry point.
    Some(config_dir.parent()?.join("bundled-geo"))
}

#[cfg(target_os = "android")]
fn android_bundled_data_candidates() -> Vec<PathBuf> {
    crate::runtime::core_paths::base_dir()
        .and_then(android_bundled_data_dir)
        .into_iter()
        .collect()
}

#[cfg(target_os = "android")]
use self::android_bundled_data_candidates as bundled_data_candidates;

/// release 构建剔除源码仓候选（见 [`bundled_data_candidates`] 上方的「打包态验证假绿」说明）。
#[cfg(not(target_os = "android"))]
fn filter_repo_candidate(
    mut candidates: Vec<PathBuf>,
    dev_manifest_dir: Option<&Path>,
    is_release: bool,
) -> Vec<PathBuf> {
    if let (true, Some(manifest_dir)) = (is_release, dev_manifest_dir) {
        let repo_prefix = manifest_dir.join("..").join("resources");
        candidates.retain(|c| !c.starts_with(&repo_prefix));
    }
    candidates
}

/// 解析随包 `resources/data/` 目录（`.srs` 出厂副本所在）：取首个真实存在的候选目录。
pub fn resolve_bundled_data_dir() -> Option<PathBuf> {
    resolve_data_candidates(bundled_data_candidates())
}

pub(crate) fn bundled_rule_set_bytes(file_name: &str) -> Result<Vec<u8>, String> {
    use polaris_config_engine::user_config::rule::{
        validate_resource_bytes, RULE_RESOURCE_MAX_BYTES,
    };
    use std::io::Read as _;

    for directory in bundled_data_candidates() {
        let path = directory.join(file_name);
        let Ok(file) = std::fs::File::open(path) else {
            continue;
        };
        if !file.metadata().is_ok_and(|metadata| metadata.is_file()) {
            continue;
        }
        let mut bytes = Vec::new();
        if file
            .take(RULE_RESOURCE_MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .is_ok()
            && bytes.len() <= RULE_RESOURCE_MAX_BYTES
            && validate_resource_bytes(RuleResourceFormat::Binary, &bytes).is_ok()
        {
            return Ok(bytes);
        }
    }
    Err(format!("未找到可用的随包规则集：{file_name}"))
}

pub(crate) fn required_builtin_rule_tags(config: &UserConfig) -> BTreeSet<String> {
    let smart = config.proxy_mode == ProxyMode::Smart;
    let legacy_resolution = config.config_schema_version.unwrap_or(0) < 4;
    let mut tags = smart_baseline_geo_tags(
        if smart { "smart" } else { "" },
        config.region_routing.as_ref(),
    );
    tags.extend(implicit_builtin_rule_tags(config));
    let rules: Vec<_> = config
        .effective_traffic_rules()
        .iter()
        .filter(|rule| {
            smart && rule.route_action().is_some()
                || (legacy_resolution
                    && rule
                        .effects
                        .as_ref()
                        .and_then(|effects| effects.route.as_ref())
                        .is_some_and(|route| {
                            route.enabled && route.destination_resolution.is_some()
                        }))
        })
        .chain(
            config
                .effective_dns_rules()
                .iter()
                .filter(|rule| rule.dns_effect().is_some()),
        )
        .filter(|rule| rule.enabled)
        .cloned()
        .collect();
    let input = RefScanInput {
        custom_rules: &rules,
        app_rules: if smart && config.app_routing_enabled != Some(false) {
            &config.app_rules
        } else {
            &[]
        },
        custom_app_presets: &config.custom_app_presets,
    };
    tags.extend(builtin_geo_rulesets().into_iter().filter_map(|builtin| {
        let id = builtin_id_for(&builtin.tag);
        (!enumerate_resource_refs(&id, &input).is_empty()
            || rules
                .iter()
                .flat_map(rule_conditions)
                .any(|condition| condition.resource_ids().any(|reference| reference == id)))
        .then_some(builtin.tag)
    }));
    tags
}

pub(crate) fn missing_required_builtin_rule_tags(config: &UserConfig, rules: &Path) -> Vec<String> {
    required_builtin_rule_tags(config)
        .into_iter()
        .filter(|tag| {
            find_builtin(tag).is_some_and(|builtin| {
                !resource_file_usable(&rules.join(builtin.file_name), RuleResourceFormat::Binary)
            })
        })
        .collect()
}

pub(crate) fn damaged_builtin_rule_tags(tags: BTreeSet<String>, rules: &Path) -> Vec<String> {
    tags.into_iter()
        .filter(|tag| {
            find_builtin(tag).is_some_and(|builtin| {
                damaged_srs_stream(&rules.join(builtin.file_name)).unwrap_or(false)
            })
        })
        .collect()
}

fn damaged_srs_stream(path: &Path) -> std::io::Result<bool> {
    use polaris_config_engine::user_config::rule::{
        validate_resource_bytes, RULE_RESOURCE_MAX_BYTES,
    };
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;

    let original = std::fs::metadata(path)?;
    if !original.is_file() || original.len() > RULE_RESOURCE_MAX_BYTES as u64 {
        return Ok(false);
    }
    let mut input = BufReader::new(std::fs::File::open(path)?);
    if validate_resource_bytes(RuleResourceFormat::Binary, input.fill_buf()?).is_err() {
        // The startup envelope check is already responsible for this case.
        return Ok(false);
    }
    input.consume(4); // SRS magic and version precede the zlib stream.
    if !damaged_srs_payload(input)? {
        return Ok(false);
    }
    let current = std::fs::metadata(path)?;
    #[cfg(unix)]
    if current.dev() != original.dev() || current.ino() != original.ino() {
        return Ok(false);
    }
    Ok(current.len() == original.len() && current.modified()? == original.modified()?)
}

/// Check the zlib payload after the SRS header within the existing decoded-size budget.
/// Core still performs the full rule-set decode.
pub(crate) fn damaged_srs_payload(mut input: impl BufRead) -> io::Result<bool> {
    use flate2::{Decompress, FlushDecompress, Status};
    use polaris_config_engine::user_config::rule::RULE_RESOURCE_MAX_BYTES;

    let mut decoder = Decompress::new(true);
    let mut output = [0; 8192];
    while decoder.total_out() < RULE_RESOURCE_MAX_BYTES as u64 {
        let bytes = input.fill_buf()?;
        let eof = bytes.is_empty();
        let (read, written) = (decoder.total_in(), decoder.total_out());
        let result = decoder.decompress(bytes, &mut output, FlushDecompress::None);
        let consumed = decoder.total_in() - read;
        if matches!(result, Ok(Status::StreamEnd)) {
            return Ok(false);
        }
        if result.is_err() || (eof && decoder.total_out() == written) {
            return Ok(true);
        }
        if consumed == 0 && decoder.total_out() == written {
            return Ok(false);
        }
        input.consume(consumed as usize);
    }
    // Larger decoded bodies can wait for the Core's full parser at connection time.
    Ok(false)
}

pub(crate) fn clear_builtin_geo_metadata(config: &mut serde_json::Value, tags: &[String]) -> bool {
    let Some(meta) = config
        .get_mut("builtinGeoMeta")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return false;
    };
    let size = meta.len();
    meta.retain(|tag, _| !tags.contains(tag));
    let changed = meta.len() != size;
    if changed && meta.is_empty() {
        if let Some(config) = config.as_object_mut() {
            config.remove("builtinGeoMeta");
        }
    }
    changed
}

fn resolve_data_candidates(candidates: Vec<PathBuf>) -> Option<PathBuf> {
    candidates.into_iter().find(|c| c.is_dir())
}

/// 从 `config.json` 原文本抽「已网络更新过」的内置 geo tag 集（`builtinGeoMeta[tag].updatedAt` 存在）。
///
/// 复用启动时图形兼容读到的原文本；无可用元数据时返回空集。
pub fn network_updated_tags_from_raw(raw: Option<&str>) -> BTreeSet<String> {
    let Some(meta) = raw
        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok())
        .and_then(|v| v.get("builtinGeoMeta").cloned())
    else {
        return BTreeSet::new();
    };
    let Some(obj) = meta.as_object() else {
        return BTreeSet::new();
    };
    obj.iter()
        .filter(|(_, v)| {
            v.get("updatedAt")
                .is_some_and(|u| !u.is_null() && u.as_str() != Some(""))
        })
        .map(|(k, _)| k.clone())
        .collect()
}

/// 生产入口：解析随包目录 → 播种到 `<config_dir>/rules`，并记日志。
///
/// **`rules` 子目录名必须与 `GenerateConfigDeps.runtime_rules_dir` 同源**
/// （`proxy.rs` 的 `dir.join("rules")`）——种到别处等于没种。
pub fn seed_builtin_rule_sets_into(config_dir: &Path, occasion: &str, opts: &SeedOptions) {
    let runtime_dir = config_dir.join("rules");
    let Some(bundled) = resolve_bundled_data_dir() else {
        // 候选清单随 Err 一起给出（与 `resolve_bundled_core_binary` / `resolve_helper_binary` 同口径）：
        // 「没找到」不带尝试过哪些路径，等于把排查成本整条推给下一个人。
        log::warn!(
            "随包规则资源目录（resources/data）未找到 → 跳过内置 geo 播种（{occasion}）；\
             尝试过：{}；智能分流的 geo 规则将被 fail-closed 剪枝，请到「规则资源」页下载",
            bundled_data_candidates()
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(" | ")
        );
        return;
    };
    // **命中路径必须可断言**：打包态验收要能在真机日志里确认它落在 `Polaris.app/Contents/Resources/`
    // 之下，而不是源码仓。只在失败时打一行 warn 是不够的——成功那条腿才是会说谎的那条。
    log::info!(
        "内置 geo 随包目录已解析（{occasion}）：{}",
        bundled.display()
    );
    let report = seed_builtin_rule_sets(&bundled, &runtime_dir, opts);
    if !report.seeded.is_empty() {
        log::info!(
            "内置 geo 规则集已播种（{occasion}）：{} 个（其中出厂态刷新 {} 个）→ {}",
            report.seeded.len(),
            report.refreshed.len(),
            runtime_dir.display()
        );
    }
    if !report.still_missing.is_empty() {
        log::warn!(
            "内置 geo 规则集播种后仍缺失或不可用（{occasion}）：{}",
            report.still_missing.join(", ")
        );
    }
}

#[cfg(test)]
mod tests;
