//! 订阅预检、新增、编辑、更新和删除由 AppRuntime 管理。原生订阅页面和
//! 调度器共用更新事务，本地文件及文本导入沿各平台的文件选择权限离线解析。

use std::{sync::Arc, time::Duration};

use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;

use polaris_net_stack::subscription::ProviderResolveControl;

use polaris_config_engine::builder::endpoint_routes::{
    is_mesh_node_unroutable, mesh_node_carries_full_tunnel,
};
use polaris_config_engine::builder::route::subscription_update_route_uses_proxy;
use polaris_config_engine::user_config::app_config::SubscriptionInterfacePolicy;
use polaris_config_engine::user_config::dns_constants::{is_sentinel_selection, DIRECT_SERVER_ID};
use polaris_config_engine::user_config::server_config::{Protocol, ServerConfig};
use polaris_config_engine::user_config::UserConfig;
use polaris_net_stack::singbox_import::ImportOrigin;
use polaris_net_stack::ssrf::DnsLookup;
#[cfg(test)]
use polaris_net_stack::subscription::default_subscription_user_agent;
use polaris_net_stack::subscription::{Conditional, ProviderFetchError, SubscriptionParseLimits};
use polaris_net_stack::subscription_error::SubscriptionErrorKind;

#[cfg(not(target_os = "ios"))]
use crate::commands::picked_file::{classify, open_picked_for_read, PickedTarget};
use crate::commands::server::{
    apply_selection_fallback,
    mesh_native::{
        preserve_subscription_mesh_overrides, subscription_mesh_source, SUBSCRIPTION_MESH_SOURCE,
        TAILSCALE_SUBSCRIPTION_LOCAL_SETTINGS,
    },
    warp_native::valid_detour,
};
use crate::i18n::{key, t, Lang};
use crate::response::ApiResponse;
use crate::runtime::auto_select::{Cause, Leg, SwitchRecord};
use crate::runtime::config::{Decision, PreparedConfigEdit};
use crate::runtime::http::{HttpRuntime, SystemDnsLookup};
use crate::runtime::management_api::SELECTOR_WRITE_FENCE;
use crate::runtime::proxy::runtime_config::{
    HotConfigEditOutcome, RuntimeApplyResult, StagedSaveOwner, SubscriptionEgress,
};
use crate::runtime::proxy::{ProxyRuntime, SwitchOutcome};
use crate::runtime::subscription_parse::SubscriptionParseExecutor;
use crate::runtime::subscription_refresh::{SubscriptionRefreshOwner, SubscriptionRefreshToken};
use crate::runtime::unlock::selected_exit_changed;
use crate::runtime::AppRuntime;

/// 主订阅首跳的唯一瞬时重试：TUN 冷启动的路由/连接池已经过 settle gate，但 Windows 数据面仍可能
/// 在首个真实请求上报一次连接类错误。300ms 只落失败腿，健康路径零等待；次数由
/// [`primary_fetch_retry_delay`] 钉死为一次，避免把 30s 超时或确定性业务错误放大成漫长假成功。
const PRIMARY_FETCH_RETRY_DELAY: Duration = Duration::from_millis(300);
/// create / update / preview 的整次拉取+provider+解析墙钟上限。commit 在成功 await 之后单独线性化，
/// 不会被 timeout future 半途打断。
const SUBSCRIPTION_OPERATION_TIMEOUT: Duration = Duration::from_secs(60);
/// Native file picks are local I/O but can still block indefinitely on a disconnected mount. Keep
/// this shorter than the parser operation deadline and return the established read failure shape.
const LOCAL_IMPORT_FILE_READ_TIMEOUT: Duration = Duration::from_secs(5);
const LOCAL_IMPORT_MAX_BYTES: u64 = 10 * 1024 * 1024;

/// 首跳错误是否值得再试一次。这里只认**尚未收到 HTTP 响应**的瞬时传输类：
/// - DNS / Refused：确定是网络瞬态；
/// - Unknown：reqwest 的 TLS/connect 源错误跨平台形态不同，分类器宁可不误判，但仍属首跳传输失败。
///
/// Timeout 已经消费 30s，不再翻倍；HTTP/SSRF/Scheme/TooLarge/Parse/Empty 都是确定性错误，重试无益。
fn primary_fetch_retry_delay(kind: SubscriptionErrorKind, retries_done: u8) -> Option<Duration> {
    (retries_done == 0
        && matches!(
            kind,
            SubscriptionErrorKind::Dns
                | SubscriptionErrorKind::Refused
                | SubscriptionErrorKind::Unknown
        ))
    .then_some(PRIMARY_FETCH_RETRY_DELAY)
}

/// 条件 GET 验证器是否随本次编辑作废：**per-sub UA 变了就作废**。
///
/// # 为什么（`DESIGN-REVIEW(ua-invalidates-validators)` 的落地）
///
/// `etag`/`lastModified` 是**上一次响应**的验证器，而机场普遍**按 UA 下发不同变体**
/// （clash / sing-box / base64 三套正文，同一个 URL）。若 ETag 是按「订阅版本」而非「响应变体」
/// 生成的（相当常见），那么换了 UA 之后带旧验证器再请求，服务端照样回 **304** ——
/// 我们短路 parse/reconcile，**新格式永远拿不到**，用户只看到「无变化」且无从排查。
///
/// 判据只看 UA 是否**真的变了**（`None`/`""`/纯空白按同一口径归一，与
/// [`resolve_subscription_ua`] 的 falsy 语义一致）：名字等不影响响应身份的编辑不该白扔验证器。
/// URL 变化也必须清除验证器；不同来源可能使用相同的 ETag，不能跨源复用。
///
/// **本函数只管 per-sub 那一级**。全局 `config.subscriptionUserAgent` 改动走 config 写命令、
/// 不经本函数 → 那条腿由 [`invalidate_validators_on_global_ua_change`] 在 config 写入侧收口
/// （`commands/config.rs` 的两个写命令各挂一处）。二者判据同源（都走 [`pick_ua`] 归一 +
/// [`resolve_subscription_ua`] 的优先级），合起来覆盖两级 UA 的全部变更面。
fn ua_changed(old_sub: &Value, new_sub: &Value) -> bool {
    pick_ua(old_sub.get("userAgent")) != pick_ua(new_sub.get("userAgent"))
}

/// 全局订阅 UA 的 config 键名（**单一真值**：解析、变更判定、config 写侧路由三处共用一个字面量）。
pub(crate) const SUBSCRIPTION_USER_AGENT_KEY: &str = "subscriptionUserAgent";

/// UA 取值归一（**falsy** 语义）：缺省 / 非字符串 / `""` / 纯空白 一律折成 `None`。
///
/// 全仓凡是「这个 UA 算不算设了」的判断都必须经本函数 —— 三处（解析优先级、per-sub 变更判定、
/// 全局变更判定）各写一遍 `trim().is_empty()` 迟早漂移，而漂移的表现是**恒 304**这种无声故障。
fn pick_ua(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 全局 `subscriptionUserAgent` 变更 → 作废**受影响订阅**的条件 GET 验证器。就地改 `new_cfg`，
/// 返回真被清掉验证器的订阅条数（供调用方记日志 / 测试断言）。
///
/// # 为什么必须有（与 [`ua_changed`] 是同一个洞的另一半）
///
/// `etag`/`lastModified` 是**上一次响应**的验证器，而机场普遍按 UA 下发不同正文变体
/// （clash / sing-box / base64 三套，同一个 URL）。ETag 若按「订阅版本」而非「响应变体」生成
/// （相当常见），换 UA 后带旧验证器再请求照样回 **304** ⇒ 我们短路 parse/reconcile，
/// **新格式永远拿不到**，用户只看到「无变化」且无从排查。per-sub UA 那一级已由 [`ua_changed`]
/// 在 `subscription_update` 里收口；全局这一级此前**无任何消费/清理点**（全仓实证），
/// 于是「改了全局 UA 仍恒 304」是一条完全没人管的腿。
///
/// # 射程为什么不是「全部订阅一把清」
///
/// 判据是**生效 UA 是否变**，不是「全局键是否变」：带 per-sub `userAgent` 覆盖的订阅，其生效 UA
/// 由第一级决定（见 [`resolve_subscription_ua`]），全局怎么改都不影响它 ⇒ 它的验证器仍然有效，
/// 清掉只会白扔一次条件 GET、把下次更新变成全量下载。所以逐订阅按 `per-sub ?? 全局` 折算前后两值再比。
///
/// 归一口径与 [`pick_ua`] 一致：`None` / `""` / 纯空白三者互相之间**不算变更**（用户把设置框清空
/// 再存回，不该把全部订阅的验证器扔掉）。
pub(crate) fn invalidate_validators_on_global_ua_change(
    old_cfg: &Value,
    new_cfg: &mut Value,
) -> usize {
    let old_global = pick_ua(old_cfg.get(SUBSCRIPTION_USER_AGENT_KEY));
    let new_global = pick_ua(new_cfg.get(SUBSCRIPTION_USER_AGENT_KEY));
    // 全局键没动 → 任何订阅的生效 UA 都不可能因此变。早退，零遍历、零改动。
    if old_global == new_global {
        return 0;
    }
    let Some(arr) = new_cfg
        .get_mut("subscriptions")
        .and_then(Value::as_array_mut)
    else {
        return 0;
    };
    let mut cleared = 0usize;
    for sub in arr.iter_mut() {
        // 生效 UA 折算：per-sub 优先（`resolve_subscription_ua` 第一级），缺省才回落全局。
        let per_sub = pick_ua(sub.get("userAgent"));
        if per_sub.is_some() {
            continue; // per-sub 覆盖 → 生效 UA 与全局无关，验证器仍有效
        }
        // 计数只算「真有验证器被扔掉」的那些，日志才不会谎报条数。
        let had = sub.get("etag").is_some() || sub.get("lastModified").is_some();
        set_or_remove(sub, "etag", None);
        set_or_remove(sub, "lastModified", None);
        if had {
            cleared += 1;
        }
    }
    cleared
}

struct SavedSubscriptionEdit {
    config: Value,
    previous: Value,
    revision: u64,
    runtime_policy_changed: bool,
    refresh_owner: Option<SubscriptionRefreshOwner>,
}

fn subscription_edit_transaction(
    config: &crate::runtime::config::ConfigManager,
    admission: &crate::runtime::subscription_refresh::SubscriptionRefreshAdmission,
    id: &str,
    expected_revision: u64,
    prepare: impl FnOnce(&Value) -> Result<Value, String>,
) -> Result<SavedSubscriptionEdit, String> {
    match config.update_subscription_edit_with_revision(admission, |cfg| {
        if config.saved_revision() != expected_revision {
            return Decision::Skip((
                Err("The subscription list changed. Reload it before editing.".into()),
                None,
            ));
        }
        let Some(idx) = cfg
            .get("subscriptions")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .position(|s| s.get("id").and_then(Value::as_str) == Some(id))
            })
        else {
            return Decision::Skip((Err(format!("订阅不存在: {id}")), None));
        };
        let mut subscription = match prepare(&cfg["subscriptions"][idx]) {
            Ok(subscription) => subscription,
            Err(error) => return Decision::Skip((Err(error), None)),
        };
        let previous = cfg.clone();
        let previous_identity = SubscriptionFetchIdentity::new(cfg, &cfg["subscriptions"][idx]);
        let next_identity = SubscriptionFetchIdentity::new(cfg, &subscription);
        let refresh_needed = previous_identity != next_identity;
        let arr = cfg
            .get_mut("subscriptions")
            .and_then(Value::as_array_mut)
            .expect("subscription index came from the same array");
        // This is the engine's entire subscription input. Keep potential binding and
        // URLTest policy changes eligible for runtime application even if currently inactive.
        let runtime_policy_changed = match (
            SubscriptionInterfacePolicy::deserialize(&arr[idx]),
            SubscriptionInterfacePolicy::deserialize(&subscription),
        ) {
            (Ok(previous), Ok(next)) => previous != next,
            _ => true,
        };
        if ua_changed(&arr[idx], &subscription)
            || subscription_url_changed(&arr[idx], &subscription)
        {
            // URL 或 UA 换了 = 响应身份变化 → 旧验证器作废，下次走全量 GET。
            set_or_remove(&mut subscription, "etag", None);
            set_or_remove(&mut subscription, "lastModified", None);
        }
        arr[idx] = subscription;
        Decision::Write((
            Ok((runtime_policy_changed, previous)),
            refresh_needed.then(|| id.to_owned()),
        ))
    }) {
        Ok((Ok((runtime_policy_changed, _previous)), Some(config), refresh_owner, _revision)) => {
            Ok(SavedSubscriptionEdit {
                config,
                previous: _previous,
                revision: _revision,
                runtime_policy_changed,
                refresh_owner,
            })
        }
        Ok((Err(error), None, None, _)) => Err(error),
        Ok(_) => unreachable!("subscription_update decision and persistence must agree"),
        Err(error) => Err(error.to_string()),
    }
}

pub(crate) struct NativeSubscriptionReceipt {
    pub revision: u64,
    pub runtime_apply: Option<RuntimeApplyResult>,
    pub refresh: Option<Value>,
}

pub(crate) async fn edit_native_subscription(
    state: &AppRuntime,
    id: &str,
    expected_revision: u64,
    fields: serde_json::Map<String, Value>,
    events: Arc<dyn SubscriptionEvents>,
) -> Result<NativeSubscriptionReceipt, String> {
    let saved = subscription_edit_transaction(
        state.config(),
        &state.subscription_refresh,
        id,
        expected_revision,
        |previous| {
            let mut candidate = previous.clone();
            let object = candidate
                .as_object_mut()
                .expect("stored subscription is a record");
            for (key, value) in fields {
                let valid = match key.as_str() {
                    "name" | "url" => value.as_str().is_some_and(|value| !value.trim().is_empty()),
                    "userAgent" | "proxyBindInterface" => value.is_null() || value.is_string(),
                    "autoUpdate" => value.is_boolean(),
                    "updateViaProxy" | "periodicSpeedTest" => value.is_null() || value.is_boolean(),
                    "speedTestIntervalMinutes" => value.is_null() || value.as_u64().is_some(),
                    _ => false,
                };
                if !valid {
                    return Err("The subscription editor received an invalid field.".into());
                }
                if value.is_null() {
                    object.remove(&key);
                } else {
                    object.insert(key, value);
                }
            }
            normalized_subscription_update(candidate)
        },
    )?;
    let runtime_apply = if saved.runtime_policy_changed {
        publish_native_subscription_write(
            state,
            events.as_ref(),
            saved.previous,
            saved.config,
            saved.revision,
        )
        .await
    } else {
        events.config_changed();
        None
    };
    let refresh = match saved.refresh_owner {
        Some(owner) => Some(perform_owned_subscription_update(events, state, &owner, false).await),
        None => None,
    };
    Ok(NativeSubscriptionReceipt {
        revision: saved.revision,
        runtime_apply,
        refresh,
    })
}

pub(crate) async fn delete_native_subscription(
    state: &AppRuntime,
    id: &str,
    expected_revision: u64,
    fallback: Option<&str>,
    events: Arc<dyn SubscriptionEvents>,
) -> Result<NativeSubscriptionReceipt, String> {
    let config = state.config();
    let transaction = config.update_with_cleanup_revision(true, |current| {
        if config.saved_revision() != expected_revision {
            return Decision::Skip(Err(
                "The subscription list changed. Reload it before deleting.".into(),
            ));
        }
        if find_subscription(current, id).is_none() {
            return Decision::Skip(Err("The subscription no longer exists.".into()));
        }
        let ids = current["servers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|server| server["subscriptionId"].as_str() == Some(id))
            .filter_map(|server| server["id"].as_str())
            .collect();
        if let Err(error) = super::server::validate_delete_targets(current, &ids, fallback) {
            return Decision::Skip(Err(error));
        }
        let previous = current.clone();
        if apply_subscription_delete(current, id, fallback).is_err() {
            return Decision::Skip(Err("The subscription no longer exists.".into()));
        }
        Decision::Write(Ok(previous))
    });
    let (previous, candidate, revision) = transaction.map_err(|error| error.to_string())?;
    let previous = previous?;
    let candidate = candidate.expect("subscription deletion only succeeds with a saved config");
    // A later owner must never lose its automatic selection to this deletion.
    if polaris_store::selection_intent_subscription(&previous) == Some(id)
        && config.saved_revision() == revision
    {
        state.proxy().auto_select_disarmed();
    }
    let runtime_apply =
        publish_native_subscription_write(state, events.as_ref(), previous, candidate, revision)
            .await;
    Ok(NativeSubscriptionReceipt {
        revision,
        runtime_apply,
        refresh: None,
    })
}

/// 暂存删除走全量保存。只认专用删除命令及保存时最近节点清理能产生的同一变更。
pub(crate) fn is_subscription_delete(before: &Value, after: &Value) -> bool {
    let (Some(old), Some(new)) = (
        before["subscriptions"].as_array(),
        after["subscriptions"].as_array(),
    ) else {
        return false;
    };
    if old.len() != new.len() + 1 {
        return false;
    }
    let index = old
        .iter()
        .zip(new)
        .position(|(a, b)| a != b)
        .unwrap_or(new.len());
    let Some(id) = old[index]["id"].as_str() else {
        return false;
    };
    let mut expected = before.clone();
    if apply_subscription_delete(&mut expected, id, after["selectedServerId"].as_str()).is_err() {
        return false;
    }
    super::server::prune_recent_server_ids_to_existing(&mut expected);
    expected == *after
}

/// 删订阅及其节点，保留仍有效的选中出口。
///
/// 返回 `Err(())` = 订阅不存在（`subscriptions` 数组在但无此 id；命令层报 err）。`subscriptions` 字段整体缺失
/// → 视为无副作用的 `Ok`（对齐原命令：`if let Some(arr)` 直接跳过、不报错）。
///
/// 选中随订阅删除时采用仍可用的指定兜底。原已悬挂的选中、旧调用或兜底失效时用直连哨兵。
fn apply_subscription_delete(
    cfg: &mut Value,
    subscription_id: &str,
    fallback_selected_id: Option<&str>,
) -> Result<(), ()> {
    // 删订阅本身。
    if let Some(arr) = cfg.get_mut("subscriptions").and_then(Value::as_array_mut) {
        if let Some(idx) = arr
            .iter()
            .position(|s| s.get("id").and_then(Value::as_str) == Some(subscription_id))
        {
            arr.remove(idx);
        } else {
            return Err(());
        }
    }
    let selected_id = cfg["selectedServerId"]
        .as_str()
        .filter(|id| !is_sentinel_selection(Some(id)))
        .map(str::to_owned);
    let mut selected_survives = false;
    let mut selected_removed = false;
    if let Some(arr) = cfg.get_mut("servers").and_then(Value::as_array_mut) {
        arr.retain(|server| {
            let keep = server["subscriptionId"].as_str() != Some(subscription_id);
            if selected_id
                .as_deref()
                .is_some_and(|id| server["id"].as_str() == Some(id))
            {
                selected_survives |= keep;
                selected_removed |= !keep;
            }
            keep
        });
    }
    // 自动选择意图指向被删的订阅 → 清回手动，不留悬空意图。
    if polaris_store::selection_intent_subscription(cfg) == Some(subscription_id) {
        if let Some(obj) = cfg.as_object_mut() {
            obj.remove(polaris_store::SELECTION_INTENT_KEY);
        }
    }
    if selected_id.is_some() && !selected_survives {
        let fallback = fallback_selected_id.filter(|id| {
            selected_removed
                && cfg["servers"].as_array().is_some_and(|servers| {
                    servers.iter().any(|server| {
                        server["id"].as_str() == Some(*id) && is_viable_fallback_exit(server)
                    })
                })
        });
        apply_selection_fallback(cfg, true, fallback);
    }
    Ok(())
}

/// 订阅更新成功结果（前端 `updateServers` 契约）。`unchanged`（304 / 内容等价）时 `true`；
/// `user_info`（本次流量/到期）有则透传供前端流量条即时刷新。
fn update_ok(
    added: usize,
    updated: usize,
    deleted: usize,
    unchanged: bool,
    user_info: Option<&Value>,
) -> Value {
    let mut v = json!({
        "success": true,
        "addedServers": added,
        "updatedServers": updated,
        "deletedServers": deleted,
        "unchanged": unchanged,
    });
    if let Some(ui) = user_info {
        v["userInfo"] = ui.clone();
    }
    v
}

/// 订阅更新的业务失败态（`success:false` + error，信封仍 ok —— 对齐旧 stub 与前端「读 data.success」）。
fn update_failure(error: impl Into<String>) -> Value {
    json!({
        "success": false,
        "addedServers": 0,
        "updatedServers": 0,
        "deletedServers": 0,
        "error": error.into(),
    })
}

const REFRESH_BLOCKED_BY_PENDING: &str = "SUBSCRIPTION_REFRESH_BLOCKED_BY_PENDING";
pub(crate) const REFRESH_BLOCKED_BY_LOCAL_DETOUR: &str =
    "SUBSCRIPTION_REFRESH_BLOCKED_BY_LOCAL_DETOUR";
const LOCAL_DETOUR_REMOVAL: &str =
    "订阅刷新会移除本地设置的前置代理。请先更换前置代理，再刷新订阅。";

fn update_blocked_by_local_detour() -> Value {
    let mut result = update_failure(LOCAL_DETOUR_REMOVAL);
    result["code"] = json!(REFRESH_BLOCKED_BY_LOCAL_DETOUR);
    result
}

fn update_blocked_by_pending() -> Value {
    let mut result = update_failure("已有配置操作尚未完成，请稍后重试订阅刷新");
    result["code"] = json!(REFRESH_BLOCKED_BY_PENDING);
    result
}

/// 把已确认的订阅刷新错误字段复制到更新结果和事件帧。
///
/// `message` 只承担脱敏诊断；渲染端应优先按 `errorKind` 取 i18n 文案，`httpStatus` 只给 HTTP 类
/// 插值。字段复制收在一处，避免手动更新终态与后台调度事件再次出现「一条有分类、一条只剩字符串」的漂移。
pub(crate) fn copy_subscription_error_metadata(source: &Value, target: &mut Value) {
    if let Some(code @ (REFRESH_BLOCKED_BY_PENDING | REFRESH_BLOCKED_BY_LOCAL_DETOUR)) =
        source.get("code").and_then(Value::as_str)
    {
        target["code"] = json!(code);
    }
    if let Some(kind) = source.get("errorKind").and_then(Value::as_str) {
        target["errorKind"] = json!(kind);
    }
    if let Some(status) = source.get("httpStatus").and_then(Value::as_u64) {
        target["httpStatus"] = json!(status);
    }
}

/// [`fetch_parse_resolve`] 的分类失败 → `updateServers` 业务失败信封。
///
/// 旧实现只抄 `message`，在这里丢掉 `errorKind/httpStatus`，导致后续进度徽标、订阅 tab tooltip 与
/// 自动更新 toast 都只能展示 reqwest 的笼统字符串。分类必须在抛出点一路保留，不能让 UI 回头猜文案。
fn update_classified_failure(classified: &Value) -> Value {
    let mut result = update_failure(
        classified
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("订阅更新失败"),
    );
    copy_subscription_error_metadata(classified, &mut result);
    result
}

/// 订阅「经代理更新」生效求值（上游 `resolveSubscriptionViaProxy`，`shared/subscription-proxy.ts`）。
///
/// 全局三态 `subscriptionProxyPolicy`（默认 `follow`）：
/// - `proxy`：所有订阅强制经代理，**忽略** per-sub；
/// - `direct`：所有订阅强制直连，**忽略** per-sub；
/// - `follow`（默认/未知值）：按 per-sub `updateViaProxy` 决定（默认 false=直连）。
pub(crate) fn resolve_subscription_via_proxy(
    policy: Option<&str>,
    sub_enabled: Option<bool>,
) -> bool {
    match policy {
        Some("proxy") => true,
        Some("direct") => false,
        _ => sub_enabled == Some(true), // follow（默认）
    }
}

/// 从整 config + 单订阅 Value 求值本次拉取是否经代理（C14 接线点）。
///
/// 读全局 `subscriptionProxyPolicy` 与该订阅 `updateViaProxy`，委托 [`resolve_subscription_via_proxy`]。
/// 独立成函数以便纯单测覆盖「配置键提取 + 三态决策」，无需真拉订阅（真经代理出口属真机门）。
fn want_proxy_for_sub(cfg: &Value, sub: &Value) -> bool {
    let policy = cfg.get("subscriptionProxyPolicy").and_then(Value::as_str);
    let sub_enabled = sub.get("updateViaProxy").and_then(Value::as_bool);
    resolve_subscription_via_proxy(policy, sub_enabled)
}

/// 全局策略是否**显式强制**经代理（`subscriptionProxyPolicy == "proxy"`）。
///
/// 与 [`want_proxy_for_sub`] 的区别是「意图强度」：`follow` 下的 `updateViaProxy=true` 是**偏好**
/// （上游 与本仓一致：端口不可用就退直连，自举友好）；`proxy` 是用户在设置页显式勾的
/// **全局强制**——它的语义是「订阅地址不许明文出网」。这两者不能共用一个静默回退。
fn proxy_policy_is_forced(cfg: &Value) -> bool {
    cfg.get("subscriptionProxyPolicy").and_then(Value::as_str) == Some("proxy")
}

/// 本次拉取的订阅 UA（三级优先级，**契约单一真值**）：
/// `subscription.userAgent` → 全局 `config.subscriptionUserAgent` → `None`（交
/// [`fetch_parse_resolve`] 落 `default_subscription_user_agent`）。
///
/// 契约声明见 `ui/src/contracts/types.ts`（per-sub 字段注释 + `subscriptionUserAgent` 字段）；
/// 上游 两条路径同式（`subscription-handlers.ts` 手动更新 + `SubscriptionScheduler` 自动更新，
/// 均为 `sub.userAgent ?? config.subscriptionUserAgent`）。
///
/// 此前后端**只读 per-sub**、全局键零消费 → 全局 UA 是死键：机场按 UA 下发不同格式（clash/sing-box/
/// base64），用户设了全局 UA 却不生效 → 拿到错格式或 0 节点。
///
/// # 与 TS `??` 的**已知差异**（登记，不是「对齐」）
///
/// 契约注释与 上游 写的都是 `sub.userAgent ?? config.subscriptionUserAgent`——**nullish** 合并：
/// 显式 `""` 是非 nullish 值，会**胜出**并把空 UA 发出去。本实现用的是 `trim().is_empty()` 过滤
/// = **falsy** 语义：空串/纯空白一律视同未设，继续向下一级回落。
///
/// 差异只在「per-sub 显式存了空串」这一格，且本实现的行为更可取：把 `User-Agent: ` 空值真发出去，
/// 机场侧多半按未知客户端处理 → 拿到错格式或 0 节点，而用户在对话框里清空输入框的意图显然是
/// 「不要 per-sub 覆盖」而非「发一个空 UA」。前端 `SubDialog` 也确实把空输入折成 `undefined`
/// （`ua.trim() || undefined`），故这一格在真实链路上几乎不可达 —— 但**导入的配置/手改的 json
/// 可以造出它**，所以行为差异必须写在这里，而不是自称「对齐 TS falsy 语义」（TS 那边是 `??`，
/// 不是 `||`，原注释名不副实）。差异已同步登记在 `ui/src/contracts/types.ts` 的 `userAgent` 字段注释。
fn resolve_subscription_ua(cfg: &Value, sub: &Value) -> Option<String> {
    pick_ua(sub.get("userAgent")).or_else(|| pick_ua(cfg.get(SUBSCRIPTION_USER_AGENT_KEY)))
}

/// Read-only display of the same UA identity and precedence used by subscription fetches.
/// The kernel version is selected bundled build identity, not a live-core probe.
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionUserAgentInfo {
    pub(crate) app_version: String,
    pub(crate) core_version: String,
    pub(crate) default_user_agent: String,
    effective_status: &'static str,
    fallback_user_agent: Option<String>,
    pub(crate) effective_user_agent: Option<String>,
    pub(crate) source: Option<&'static str>,
}

fn describe_subscription_user_agent(
    cfg: Option<&Value>,
    draft: &Value,
    app_version: &str,
    core_version: &str,
    default_user_agent: String,
) -> Result<SubscriptionUserAgentInfo, &'static str> {
    // Do not present core_version's compatibility sentinel as a measured version.
    if [app_version, core_version, default_user_agent.as_str()]
        .iter()
        .any(|value| value.trim().is_empty() || *value == "unknown")
    {
        return Err("Selected application/kernel User-Agent identity is unavailable");
    }
    // A cold/busy saved config must not conceal known build identity, but neither
    // may its absence promote the app default to an allegedly effective UA.
    let mut info = SubscriptionUserAgentInfo {
        app_version: app_version.to_owned(),
        core_version: core_version.to_owned(),
        default_user_agent,
        effective_status: "unavailable",
        fallback_user_agent: None,
        effective_user_agent: None,
        source: None,
    };
    if let Some(cfg) = cfg {
        info.fallback_user_agent = Some(
            resolve_subscription_ua(cfg, &json!({}))
                .unwrap_or_else(|| info.default_user_agent.clone()),
        );
        info.effective_user_agent = Some(
            resolve_subscription_ua(cfg, draft).unwrap_or_else(|| info.default_user_agent.clone()),
        );
        info.source = Some(if pick_ua(draft.get("userAgent")).is_some() {
            "subscription"
        } else if pick_ua(cfg.get(SUBSCRIPTION_USER_AGENT_KEY)).is_some() {
            "global"
        } else {
            "default"
        });
        info.effective_status = "ready";
    }
    Ok(info)
}

/// Read-only projection of the proposed outbound User-Agent and its source.
pub(crate) fn native_subscription_user_agent_info(
    state: &AppRuntime,
    user_agent: &str,
) -> ApiResponse<SubscriptionUserAgentInfo> {
    // Resolve build identity outside the saved-state fence; its projection is memory-only.
    let app_version = env!("CARGO_PKG_VERSION");
    let core_version = crate::runtime::core_version::selected_bundled_version();
    let default_user_agent = crate::runtime::http::app_user_agent();
    let draft = json!({ "userAgent": user_agent });
    let build_info = match describe_subscription_user_agent(
        None,
        &draft,
        app_version,
        core_version,
        default_user_agent.clone(),
    ) {
        Ok(info) => info,
        Err(error) => {
            return ApiResponse::err_with_code(error, "subscriptionUserAgentUnavailable");
        }
    };
    let result = state.config().try_with_saved_commit(|cfg| {
        describe_subscription_user_agent(
            Some(cfg),
            &draft,
            app_version,
            core_version,
            default_user_agent,
        )
    });
    match result {
        Ok(Ok(info)) => ApiResponse::ok(info),
        Ok(Err(error)) => ApiResponse::err_with_code(error, "subscriptionUserAgentUnavailable"),
        Err(_) => ApiResponse::ok(build_info),
    }
}

/// 选择本次拉取的 HTTP client + 是否**实际**经代理入口。返回 `(client, via_proxy, egress)`，
/// `egress` 是运行核出口见证；强制档没有见证即拒绝，不发出拉取。
///
/// `want_proxy` 且 D 的路由经代理 → 经 **subscription-update-in** 借道：有见证用见证端口；
/// 见证暂时不可用时 `follow` 档沿用运行核的专用入口（核在跑且端口有效），不改用 App 直连。
/// 该入口先远端解析、拒绝私网目标，再把已审查 IP 钉到既有更新出口。否则直连（不假装）。
///
/// **scheme 已对齐**（原 review-queue 条目 `sub-update-in-scheme`，已闭合）：改用
/// [`HttpRuntime::via_local_socks_proxy`]（`socks5://`），对齐 上游 `UpdateNetwork` 的
/// `proxyRules: socks5://127.0.0.1:<subscription-update-in>`。此前用的是 `via_local_proxy`（`http://`），而
/// 专用入口是 sing-box `type:"socks"` 入站 → 明文 HTTP 打 socks 服务器首字节就对不上、必断连
/// → 本条链**恒失败**。`icon_cache` 同一口同一错，一并改。
///
/// **注意别改回共用一个构造器**：`speedtest` 的探测池 `probe-in-k` 是纯 `http` 入站，socks5 打不通；
/// 两个 scheme 各有其入站，见 [`HttpRuntime::via_local_socks_proxy`] 文档的入站对照表。
/// 协议握手由 `runtime::http` 的 `via_local_socks_proxy_really_speaks_socks5_to_a_socks_inbound`
/// 单测钉住；专用入口的真核 resolve/reject/pin 顺序由 config-engine integration fixture 钉住。
fn backend_subscription_route_uses_proxy(cfg: &Value) -> bool {
    serde_json::from_value::<UserConfig>(cfg.clone())
        .is_ok_and(|typed| subscription_update_route_uses_proxy(&typed))
}

async fn select_fetch_client(
    state: &AppRuntime,
    route_uses_proxy_d: bool,
    want_proxy: bool,
) -> (Arc<HttpRuntime>, bool, Option<SubscriptionEgress>) {
    // The listener existing is not enough: the generated route may deliberately terminate at
    // direct (direct mode/sentinel, block management exemption, empty selector, mesh fallback).
    // Only return an egress witness when the saved route and the running core both prove a proxy.
    if want_proxy && route_uses_proxy_d {
        let egress = state.proxy().subscription_egress().await;
        let status = state.proxy().status();
        let port = fetch_inbound_port(
            egress.as_ref().map(|egress| egress.port()),
            status.running,
            status.subscription_update_in_port,
        );
        if let Some(port) = port {
            // Android 上该入站要求本次起核的一次性凭据（桌面 `None`）；缺了 socks 认证失败 ⇒ 订阅恒失败。
            let auth = state.proxy().loopback_auth();
            if let Ok(c) = HttpRuntime::via_local_socks_proxy(port, auth.as_ref()) {
                return (Arc::new(c), true, egress);
            }
        }
    }
    (state.http().clone(), false, None)
}

/// The witnessed inbound, else a running core's inbound as before the witness existed: `follow`
/// does not fall back to App's direct client because the witness is momentarily unavailable.
fn fetch_inbound_port(witnessed: Option<u16>, running: bool, port: u16) -> Option<u16> {
    witnessed.or_else(|| (running && port != 0).then_some(port))
}

/// Run a forced-proxy fetch until it finishes or an egress write revokes it (`None`).
///
/// The lease is declared before the pinned pipeline, so it is released only after the pipeline
/// is dropped: a writer waiting in [`SelectorWriteFence::begin`] proceeds once nothing more can
/// be sent. Revocation touches only atomics and futures, never a lock a writer may hold.
///
/// Accepted residual: a restart or stop does not pass the fence, so it does not revoke an
/// in-flight fetch. The token's generation, pid, start time and port still reject its commit,
/// but bytes already sent through a new core that reuses the inbound port are not recalled.
///
/// [`SelectorWriteFence::begin`]: crate::runtime::management_api::SelectorWriteFence::begin
async fn fetch_unless_egress_revoked<T>(
    forced_egress: Option<&SubscriptionEgress>,
    provider_control: Option<&ProviderResolveControl>,
    pipeline: impl std::future::Future<Output = T>,
) -> Option<T> {
    let Some(egress) = forced_egress else {
        return Some(pipeline.await);
    };
    let _lease = SELECTOR_WRITE_FENCE.forced_fetch();
    tokio::pin!(pipeline);
    tokio::select! {
        biased;
        () = SELECTOR_WRITE_FENCE.changed_since(egress.selector_epoch()) => {
            if let Some(control) = provider_control {
                control.cancel();
            }
            None
        }
        outcome = &mut pipeline => Some(outcome),
    }
}

/// A fetch forced at its start or at its commit is answered only through an unchanged egress;
/// `follow` keeps its direct fallback and is not rechecked.
fn refresh_egress_holds<T>(
    forced_at_start: bool,
    egress: Option<&T>,
    still: impl FnOnce(&T) -> bool,
) -> bool {
    !forced_at_start || egress.is_some_and(still)
}

/// The policy as of the commit: under `proxy`, only a fetch through a witnessed egress that still
/// holds may be published, even if the fetch started under `follow` or `direct`.
fn forced_policy_admits(cfg: &Value, egress_held: bool) -> Result<(), String> {
    if proxy_policy_is_forced(cfg) && !egress_held {
        return Err(FORCED_PROXY_UNAVAILABLE.to_owned());
    }
    Ok(())
}

const FORCED_PROXY_UNAVAILABLE: &str =
    "全局策略要求「所有订阅经代理更新」，但当前代理不可用，或订阅专用入口的后端路由实际落到直连。\
     已中止本次更新以避免订阅地址明文外泄；请先启动代理，或把订阅代理策略改为「跟随」/「直连」。";

/// SubscriptionFetchError → 前端分类错误 Value（`{ok:false, errorKind, message, httpStatus?}`）。
fn classify_fetch_error(e: &polaris_net_stack::subscription::SubscriptionFetchError) -> Value {
    // SubscriptionErrorKind serde 小写字面量 = TS errorKind，逐字对齐。
    let kind = serde_json::to_value(e.kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string());
    let mut out = json!({ "ok": false, "errorKind": kind, "message": e.message });
    if let Some(status) = e.http_status {
        out["httpStatus"] = json!(status);
    }
    out
}

/// provider 子拉取失败的**永久性分类**（`SubscriptionFetchError` → [`ProviderFetchError`]）。
///
/// 判据 = 「重试还会不会变好」，不是「错得严不严重」：
/// - **permanent**：4xx（404 删了 / 403 撤权 / 410 gone）、SSRF guard 拒绝、URL 非法/协议不支持
///   —— 这些下一轮、下一天都还是一样。
/// - **transient**：超时、连不上、5xx、429（限流，等等就好）、正文解析失败（可能是 WAF 错误页）。
///
/// 为什么分类必须在这一层：`SubscriptionErrorKind` 与 `http_status` 只有拉取层有；net-stack 的编排
/// 函数只拿到一个 `String`，在那里靠子串猜状态码是必然漂移的假判据。分类结果决定
/// **该 provider 名下的存量节点本轮删不删**（见 [`ProviderFetchError`] 文档）。
fn classify_provider_fetch_error(
    e: &polaris_net_stack::subscription::SubscriptionFetchError,
) -> ProviderFetchError {
    // 429 = 限流：状态码在 4xx 段但语义是「稍后再来」→ 归 transient（否则一次限流就删光节点）。
    let permanent_status = matches!(e.http_status, Some(s) if (400..500).contains(&s) && s != 429);
    // SSRF guard 拒绝（内网/回环/重定向超限）与非 http(s) 协议：URL 本身的问题，重试不转好。
    let permanent_kind = matches!(
        e.kind,
        SubscriptionErrorKind::Ssrf | SubscriptionErrorKind::Scheme
    );
    if permanent_status || permanent_kind {
        ProviderFetchError::permanent(e.message.clone())
    } else {
        ProviderFetchError::transient(e.message.clone())
    }
}

// ── 订阅更新进度（`EVENT_SUBSCRIPTION_UPDATE_PROGRESS`）──────────────────────────
//
// 形态判据（为什么是**阶段名 + provider 计数**，不是百分比）：
//
// 百分比要求「已收字节 / 总字节」。总字节这一半是有的（`content-length` 响应头在
// `MinimalResponse::headers` 里，体积闸 `subscription.rs:421` 正在读它）——**分子这一半结构上不存在**：
// `HttpClient::fetch` 返回的是**已缓冲完的 `MinimalResponse.body: Vec<u8>`**（SSRF/重定向/体积三道
// guard 都建立在「整体收完再判」上），调用方拿到它时下载已经结束，中途没有任何可数的字节流。
// 这与同仓 `commands/rules::download_with_progress` 判 `percent: null` 是**同一条**结论
// （那里逐字写着「宁可没有进度条，也不编一个匀速爬升的假条」），本处照同一口径。
//
// 且即便把传输层改成流式，百分比对本场景仍是错的呈现：订阅正文典型几十 KB，耗时几乎全在 TTFB
// （DNS + TLS + 机场服务端现场生成配置），进度条会在 0% 上冻十几秒再瞬间到 100%——比没有更误导。
//
// 真正有量的地方只有一处：Clash `proxy-providers` 的**并发子拉取**（可数、每个最长 15s），
// 那里按真实完成数给 `done/total`。其余阶段给阶段名。

/// 原生宿主和隔离测试共用同一订阅进度接口。
pub(crate) trait UpdateProgressSink: Send + Sync {
    fn emit(&self, frame: Value);

    /// 主正文已拉完、同步解析即将开始。旧更新进度无需展示这一细阶段；原子创建任务覆盖它，
    /// 让 renderer 能区分仍可中断的网络与解析腿。
    fn primary_fetched(&self) {}
}

/// Publication shared by direct actions and scheduled refreshes. These callbacks may
/// enqueue only when called under a publication fence.
pub(crate) trait SubscriptionEvents: Send + Sync {
    fn progress(&self, frame: Value, token: &SubscriptionRefreshToken);
    fn automatic_update(&self, frame: Value);
    fn config_changed(&self);
    fn invalidate_unlock(&self, runtime: &AppRuntime, running: bool);
}

/// Attach the owner identity and generation to refresh progress.
struct OwnedUpdateProgress {
    events: Arc<dyn SubscriptionEvents>,
    subscription_id: String,
    token: crate::runtime::subscription_refresh::SubscriptionRefreshToken,
}

impl UpdateProgressSink for OwnedUpdateProgress {
    fn emit(&self, mut frame: Value) {
        if let Some(obj) = frame.as_object_mut() {
            obj.insert("subscriptionId".to_string(), json!(self.subscription_id));
            obj.insert("generation".to_string(), json!(self.token.generation()));
        }
        self.token
            .with_current(|| self.events.progress(frame, &self.token));
    }
}

/// 由 [`perform_subscription_update_inner`] 的返回值派生**终态帧**（纯函数）。
///
/// 输入就是前端 `updateServers` 拿到的那个业务结果 —— 终态帧与它同源，故不可能出现
/// 「toast 说成功、订阅栏挂着失败」这种两个真值源打架的形态。
fn terminal_progress_frame(result: &Value) -> Value {
    if result.get("success").and_then(Value::as_bool) != Some(true) {
        let mut frame = json!({
            "phase": "failed",
            "error": result.get("error").and_then(Value::as_str).unwrap_or_default(),
        });
        copy_subscription_error_metadata(result, &mut frame);
        return frame;
    }
    if result.get("unchanged").and_then(Value::as_bool) == Some(true) {
        return json!({ "phase": "unchanged" });
    }
    let count = |k: &str| result.get(k).and_then(Value::as_u64).unwrap_or(0);
    json!({
        "phase": "done",
        "added": count("addedServers"),
        "updated": count("updatedServers"),
        "deleted": count("deletedServers"),
    })
}

/// 单订阅拉取 + 对账 + 落盘 + 元数据回写（items 2/3/6/7）。**命令与 scheduler 共用**。
///
/// 返回业务结果 Value（`{success, addedServers, updatedServers, deletedServers, unchanged?, userInfo?}`
/// 或 `{success:false, error}`）；信封由调用方包 ok（前端读 `data.success`）。
///
/// 本函数是**薄壳**：只负责「起手一帧 + 终态一帧」，真实现全在
/// [`perform_subscription_update_inner`]。这样拆的唯一理由是**终态必达**——内层有七八条
/// `return update_failure(...)` 早退，逐条在前面补一句 emit 是能写对，但下一个人新加一条早退时
/// 不会想起来补，订阅栏就会永远挂在「更新中」。派生自返回值 ⇒ 结构上漏不掉。
pub(crate) async fn perform_subscription_update(
    events: Arc<dyn SubscriptionEvents>,
    state: &AppRuntime,
    subscription_id: &str,
    auto_rebuild: bool,
) -> Value {
    // Reject overlaps before emitting progress: a rejected request must not publish a
    // terminal frame over the current owner's still-running progress.
    let Some(owner) = state.subscription_refresh.try_admit(subscription_id) else {
        return update_failure("该订阅正在更新，请等待当前更新完成后重试");
    };
    perform_owned_subscription_update(events, state, &owner, auto_rebuild).await
}

pub(crate) async fn refresh_native_subscription(
    state: &AppRuntime,
    subscription_id: &str,
    expected_revision: u64,
    events: Arc<dyn SubscriptionEvents>,
) -> Value {
    let config = state.config();
    let admitted = config.update(|current| {
        let result = if config.saved_revision() != expected_revision {
            Err("The subscription list changed. Reload it before refreshing.")
        } else if find_subscription(current, subscription_id).is_none() {
            Err("The subscription no longer exists.")
        } else {
            state
                .subscription_refresh
                .try_admit(subscription_id)
                .ok_or("This subscription is already refreshing.")
        };
        Decision::Skip(result)
    });
    match admitted {
        Ok((Ok(owner), None)) => {
            perform_owned_subscription_update(events, state, &owner, false).await
        }
        Ok((Err(error), _)) => update_failure(error),
        Err(error) => update_failure(error.to_string()),
        Ok((Ok(_), Some(_))) => unreachable!("refresh admission cannot write config"),
    }
}

async fn publish_native_subscription_write(
    state: &AppRuntime,
    events: &dyn SubscriptionEvents,
    previous: Value,
    candidate: Value,
    revision: u64,
) -> Option<RuntimeApplyResult> {
    use crate::runtime::proxy::runtime_config::SavedEditScope;

    let old_selected = previous["selectedServerId"].as_str().map(str::to_owned);
    let owner = StagedSaveOwner::capture(state.proxy(), revision);
    let receipt = Box::pin(state.proxy.apply_saved_edit_if_current(
        previous,
        candidate.clone(),
        owner,
        SavedEditScope::Exact,
        |_| {},
    ))
    .await;
    publish_saved_subscription_refresh(
        events,
        state,
        &candidate,
        old_selected.as_deref(),
        revision,
        receipt.as_ref(),
    );
    receipt
}

async fn perform_owned_subscription_update(
    events: Arc<dyn SubscriptionEvents>,
    state: &AppRuntime,
    owner: &crate::runtime::subscription_refresh::SubscriptionRefreshOwner,
    auto_rebuild: bool,
) -> Value {
    let started = std::time::Instant::now();
    let token = owner.token();
    let subscription_id = token.subscription_id();
    let sink: Arc<dyn UpdateProgressSink> = Arc::new(OwnedUpdateProgress {
        events: events.clone(),
        subscription_id: subscription_id.to_owned(),
        token: token.clone(),
    });
    sink.emit(json!({ "phase": "fetching" }));
    let mut result = perform_subscription_update_inner(
        events.as_ref(),
        state,
        subscription_id,
        &sink,
        owner,
        auto_rebuild,
    )
    .await;
    if !token.is_current() {
        result = json!({"success":false,"superseded":true,"addedServers":0,"updatedServers":0,"deletedServers":0});
    }
    result["generation"] = json!(token.generation());
    sink.emit(terminal_progress_frame(&result));
    log::info!(
        "subscription refresh lifecycle: generation={} total_ms={} success={} superseded={}",
        token.generation(),
        started.elapsed().as_millis(),
        result["success"] == true,
        result["superseded"] == true
    );
    result
}

/// 真实现。**任何早退都不必自己发终态帧**——外壳按返回值派生（见
/// [`perform_subscription_update`] 文档）。
async fn perform_subscription_update_inner(
    events: &dyn SubscriptionEvents,
    state: &AppRuntime,
    subscription_id: &str,
    sink: &Arc<dyn UpdateProgressSink>,
    owner: &crate::runtime::subscription_refresh::SubscriptionRefreshOwner,
    auto_rebuild: bool,
) -> Value {
    let update_started = std::time::Instant::now();
    let operation_deadline = update_started + SUBSCRIPTION_OPERATION_TIMEOUT;
    // 1) 取订阅元数据（URL + per-sub UA/viaProxy + 条件 GET 验证器）。
    let initial_config_started = std::time::Instant::now();
    let cfg = match state.config().load_full() {
        Ok(c) => c,
        Err(e) => return update_failure(format!("{e}")),
    };
    let initial_config_ms = initial_config_started.elapsed().as_millis();
    let Some(sub) = find_subscription(&cfg, subscription_id) else {
        return update_failure(format!("订阅不存在: {subscription_id}"));
    };
    let url = match sub
        .get("url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        Some(u) => u.to_string(),
        None => return update_failure("订阅缺少 URL"),
    };
    let user_agent = resolve_subscription_ua(&cfg, &sub);
    let fetch_identity = SubscriptionFetchIdentity::new(&cfg, &sub);
    let want_proxy = want_proxy_for_sub(&cfg, &sub);
    // 条件 GET：provider 型订阅豁免（主正文 304 掩盖 provider 独立变化）；否则带上次验证器。
    let conditional = if sub.get("hasProviders").and_then(Value::as_bool) == Some(true) {
        None
    } else {
        Some(Conditional {
            etag: sub.get("etag").and_then(Value::as_str).map(str::to_string),
            last_modified: sub
                .get("lastModified")
                .and_then(Value::as_str)
                .map(str::to_string),
        })
    };

    // 2) 拉取 + 解析 + provider 编排。
    let forced_at_start = proxy_policy_is_forced(&cfg);
    let (client, via_effective, egress) = select_fetch_client(
        state,
        backend_subscription_route_uses_proxy(&cfg),
        want_proxy,
    )
    .await;

    // 2a) **显式强制经代理却经不了 → fail-closed，绝不静默直连**。
    //
    // `subscriptionProxyPolicy="proxy"` 是用户在设置页显式勾的全局强制，语义 = 「订阅地址不许
    // 明文出网」。核未跑 / `subscription-update-in` 口为 0 时静默回退直连，会把订阅 URL 的 DNS 查询与 TLS SNI
    // 直接暴露给本地网络 —— 而且 `result` 里没有任何一个字段能让用户看出这次是明文拉的
    // （`{success:true, addedServers:…}` 与经代理成功**逐字无别**）。这不是「降级 UX」，是把用户
    // 明确要求避开的那件事悄悄做了。
    //
    // 为什么这里与 上游 分叉（**刻意**）：上游的回退发生在它只有 per-sub `viaProxy` 偏好的路径上
    // （`SubscriptionService:690-698`），那是「偏好落空 → 退直连」，合理；本仓的三态策略多出一个
    // **显式强制**档，对它照抄回退就是把「强制」实现成了「建议」。`follow` 档（含 per-sub
    // `updateViaProxy=true`）**保持**静默回退不变，自举友好不受影响。
    if egress.is_none() && forced_at_start {
        let st = state.proxy().status();
        log::warn!(
            "订阅 {subscription_id} 更新中止：全局策略强制经代理，但代理不可用\
             （running={}, subscription_update_in_port={}）——不静默直连，以免订阅地址明文外泄",
            st.running,
            st.subscription_update_in_port
        );
        return update_failure(FORCED_PROXY_UNAVAILABLE);
    }
    drop(cfg);

    let pipeline_started = std::time::Instant::now();
    let lookup = SystemDnsLookup;
    let provider_control = ProviderResolveControl::default();
    let pipeline = fetch_parse_resolve(
        client,
        &lookup,
        &url,
        subscription_id,
        via_effective,
        user_agent.as_deref(),
        conditional.as_ref(),
        Some(sink),
        Some(&provider_control),
        Arc::clone(state.subscription_parse()),
        operation_deadline,
    );
    let forced_egress = egress.as_ref().filter(|_| forced_at_start);
    let outcome = match await_refresh_pipeline(
        owner,
        &provider_control,
        operation_deadline,
        fetch_unless_egress_revoked(forced_egress, Some(&provider_control), pipeline),
    )
    .await
    {
        Some(Ok(Some(Ok(outcome)))) => outcome,
        Some(Ok(Some(Err(err_value)))) => return update_classified_failure(&err_value),
        Some(Ok(None)) => {
            log::warn!(
                "订阅 {subscription_id} 更新中止：拉取期间代理出口被改写，强制经代理下不提交"
            );
            return update_failure(FORCED_PROXY_UNAVAILABLE);
        }
        Some(Err(_)) => return update_classified_failure(&operation_timeout_error()),
        None => {
            return json!({"success":false,"superseded":true,"addedServers":0,"updatedServers":0,"deletedServers":0})
        }
    };
    let fetch_pipeline_ms = pipeline_started.elapsed().as_millis();

    // A built-in update publishes its file and metadata together. Keep that
    // publication outside the refresh's prepared edit and Core settlement.
    let publication_wait_started = std::time::Instant::now();
    let resource_publication = tokio::time::timeout_at(
        operation_deadline.into(),
        state.config().lock_builtin_rule_publication(),
    )
    .await;
    let publication_wait_ms = publication_wait_started.elapsed().as_millis();
    let Ok(_resource_publication) = resource_publication else {
        log::info!(
            "subscription reconcile timing: outcome=publication_timeout initial_config_ms={initial_config_ms} fetch_pipeline_ms={fetch_pipeline_ms} publication_wait_ms={publication_wait_ms} total_ms={}",
            update_started.elapsed().as_millis()
        );
        return update_classified_failure(&operation_timeout_error());
    };

    // Both commit branches below publish this fetch; a forced one must still own its egress.
    // They re-read the policy, so turning it to forced mid-fetch also needs that witness.
    let egress_held = egress
        .as_ref()
        .is_some_and(|egress| state.proxy().subscription_egress_still(egress));
    if forced_at_start && !egress_held {
        log::warn!("订阅 {subscription_id} 更新中止：拉取后代理出口复核未通过，强制经代理下不提交");
        return update_failure(FORCED_PROXY_UNAVAILABLE);
    }

    // 3) 304 无变化 → 仅刷元数据（lastUpdated + 验证器），不 reconcile；落盘后发空配置失效信号，不发布 HOT 事务。
    if outcome.not_modified {
        let apply_started = std::time::Instant::now();
        let transaction_started = std::time::Instant::now();
        if let Err(error) = refresh_not_modified_metadata(
            state.config(),
            subscription_id,
            &fetch_identity,
            &owner.token(),
            egress_held,
            outcome.user_info.as_ref(),
            outcome.etag.as_deref(),
            outcome.last_modified.as_deref(),
            || events.config_changed(),
        ) {
            return update_failure(error);
        }
        let transaction_ms = transaction_started.elapsed().as_millis();
        log::info!(
            "subscription reconcile timing: outcome=not_modified initial_config_ms={initial_config_ms} fetch_pipeline_ms={fetch_pipeline_ms} publication_wait_ms={publication_wait_ms} config_transaction_ms={transaction_ms} reconcile_total_ms={} total_ms={}",
            apply_started.elapsed().as_millis(),
            update_started.elapsed().as_millis()
        );
        return update_ok(0, 0, 0, true, None);
    }

    // 4) 空集（非 partial）→ merge-only 失败：0 节点极可能拉取半通/解析失败，permanent 删不可逆。
    if outcome.servers.is_empty() && !outcome.partial {
        let detail = outcome
            .warnings
            .first()
            .cloned()
            .unwrap_or_else(|| "解析得到 0 个可用节点".to_string());
        return update_failure(detail);
    }

    // 5) reconcile（最新 config；partial → merge_only 防穿仓）。
    //
    // 网络腿到此为止，余下是对账 + 落盘 + 热应用判定。单独报一个阶段是因为
    // 它与「拉取中」的失败含义完全不同：卡在这里是本地磁盘/配置问题，不是机场不通。
    sink.emit(json!({ "phase": "reconciling" }));
    let apply_started = std::time::Instant::now();
    let transaction_started = std::time::Instant::now();
    // 对账以当前落盘版本为基准。后续提交在同一版本上记录延迟清理，直到原持有者安全退出。
    let token = owner.token();
    let transaction = state.config().prepare_config_edit(|cfg| {
        if !token.is_current() {
            return Decision::Skip(Err("subscription refresh superseded".to_owned()));
        }
        if let Err(error) = fetch_identity.check_current(cfg, subscription_id) {
            return Decision::Skip(Err(error));
        }
        if let Err(error) = forced_policy_admits(cfg, egress_held) {
            return Decision::Skip(Err(error));
        }
        let old_selected = cfg
            .get("selectedServerId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let user_info = outcome.user_info.clone();
        let recon = reconcile_subscription_servers(
            cfg,
            subscription_id,
            outcome.servers,
            outcome.partial,
            &outcome.failed_providers,
        );
        if recon.blocked_by_local_detour {
            return Decision::Skip(Err(LOCAL_DETOUR_REMOVAL.into()));
        }
        let content_changed = recon.added > 0 || recon.updated > 0 || recon.deleted > 0;
        // 自动选择意图下，这次刷新删掉了当前胜出节点：对账给出的兜底出口不分订阅，这里改取意图
        // 指向的订阅里仍存在且未改动的最优候选；没有则沿用兜底（状态里会标出出口不在订阅内）。
        prefer_auto_exit_after_removal(cfg, old_selected.as_deref(), |cfg| {
            state
                .proxy()
                .auto_select_fallback(cfg)
                .map(|candidate| candidate.node_id)
        });

        // 6) 元数据回写到 sub 记录（lastUpdated + userInfo + 验证器 + hasProviders）。
        write_sub_metadata(
            cfg,
            subscription_id,
            user_info.as_ref(),
            outcome.etag.as_deref(),
            outcome.last_modified.as_deref(),
            outcome.has_providers,
        );
        Decision::Write(Ok((
            recon,
            old_selected,
            user_info,
            content_changed,
            outcome.partial,
        )))
    });
    let transaction_ms = transaction_started.elapsed().as_millis();
    let ((recon, old_selected, user_info, content_changed, partial), edit) = match transaction {
        Ok((Ok(result), Some(edit))) => (result, edit),
        Ok((Err(error), None)) if error == LOCAL_DETOUR_REMOVAL => {
            return update_blocked_by_local_detour();
        }
        Ok((Err(error), None)) => return update_failure(error),
        Ok(_) => unreachable!("subscription reconcile decision and candidate must agree"),
        Err(e) => return update_failure(format!("{e}")),
    };
    let commit_started = std::time::Instant::now();
    let (revision, receipt, pending_apply) = match commit_subscription_refresh(
        state,
        &token,
        &edit,
        content_changed,
        auto_rebuild,
    )
    .await
    {
        Ok(Some(saved)) => saved,
        Ok(None) => {
            return json!({"success":false,"superseded":true,"addedServers":0,"updatedServers":0,"deletedServers":0})
        }
        Err(result) => return result,
    };
    let commit_ms = commit_started.elapsed().as_millis();

    // 7) 节点内容未变时只刷新元数据。部分拉取仍保留自己的终态。
    if !content_changed {
        publish_subscription_metadata(&token, || events.config_changed());
        let outcome = if partial {
            "partial_unchanged"
        } else {
            "unchanged"
        };
        log::info!(
            "subscription reconcile timing: outcome={outcome} initial_config_ms={initial_config_ms} fetch_pipeline_ms={fetch_pipeline_ms} publication_wait_ms={publication_wait_ms} config_transaction_ms={transaction_ms} commit_ms={commit_ms} reconcile_total_ms={} total_ms={}",
            apply_started.elapsed().as_millis(),
            update_started.elapsed().as_millis()
        );
        return update_ok(0, 0, 0, !partial, user_info.as_ref());
    }

    // 8) Publish the completed operation. Live-exit bookkeeping consumes the exact Core receipt.
    publish_saved_subscription_refresh(
        events,
        state,
        &edit.candidate,
        old_selected.as_deref(),
        revision,
        receipt.as_ref(),
    );
    log::info!(
        "subscription reconcile timing: outcome=changed initial_config_ms={initial_config_ms} fetch_pipeline_ms={fetch_pipeline_ms} publication_wait_ms={publication_wait_ms} config_transaction_ms={transaction_ms} commit_ms={commit_ms} reconcile_total_ms={} total_ms={}",
        apply_started.elapsed().as_millis(),
        update_started.elapsed().as_millis()
    );
    let mut result = update_ok(
        recon.added,
        recon.updated,
        recon.deleted,
        false,
        user_info.as_ref(),
    );
    if pending_apply {
        result["pendingApply"] = json!(true);
    }
    result
}

async fn commit_subscription_refresh(
    state: &AppRuntime,
    token: &SubscriptionRefreshToken,
    edit: &PreparedConfigEdit,
    content_changed: bool,
    auto_rebuild: bool,
) -> Result<Option<(u64, Option<RuntimeApplyResult>, bool)>, Value> {
    if !token.is_current() {
        return Ok(None);
    }
    let store_error = |error: polaris_store::StoreError| update_failure(error.to_string());
    if !content_changed {
        return Ok(state
            .config()
            .commit_prepared_config_edit(edit, || token.is_current(), |_| {})
            .map_err(&store_error)?
            .map(|revision| (revision, None, false)));
    }
    let owner = StagedSaveOwner::capture(state.proxy(), edit.revision);
    // The sole producer of refresh supersession commits a new configuration revision
    // under the same writer, so the shared prospective Apply CAS also fences the token.
    match Box::pin(state.proxy.apply_hot_subscription_edit(edit, auto_rebuild))
        .await
        .map_err(&store_error)?
    {
        HotConfigEditOutcome::Saved {
            revision,
            runtime_apply,
            saved_offline,
        } => {
            let pending = !saved_offline
                && runtime_apply
                    .as_ref()
                    .is_none_or(|receipt| receipt.pending_apply);
            Ok(Some((
                revision,
                runtime_apply.map(|receipt| *receipt),
                pending,
            )))
        }
        HotConfigEditOutcome::NeedsManual(_) => {
            let revision = state
                .proxy()
                .commit_manual_resource_edit(edit, owner)
                .await
                .map_err(&store_error)?;
            Ok(revision.map(|revision| (revision, None, true)))
        }
        HotConfigEditOutcome::BlockedByPending => Err(update_blocked_by_pending()),
        HotConfigEditOutcome::Conflict => Ok(None),
        HotConfigEditOutcome::Retryable | HotConfigEditOutcome::HostOwnershipChanged(_) => {
            Err(update_failure("内核暂时无法应用订阅更新，请重试"))
        }
        HotConfigEditOutcome::Rejected(_) => Err(update_failure("内核拒绝了订阅更新")),
    }
}

fn publish_saved_subscription_refresh(
    events: &dyn SubscriptionEvents,
    state: &AppRuntime,
    candidate: &Value,
    old_selected: Option<&str>,
    revision: u64,
    receipt: Option<&RuntimeApplyResult>,
) {
    events.config_changed();
    let proxy = state.proxy();
    proxy.push_pending_changes();
    if state.config().saved_revision() != revision {
        return;
    }
    let outcome = receipt
        .filter(|receipt| {
            receipt.core_state == Some("committed")
                && matches!(receipt.status, "hotApplied" | "hotDurabilityPending")
                && receipt.runtime_generation == Some(proxy.core_generation())
                && receipt
                    .selection_intent_generation
                    .is_some_and(|intent| proxy.selector_intent_is_current(intent))
        })
        .map(|_| SwitchOutcome::HotSwitched);
    record_auto_exit_after_removal(proxy, candidate, old_selected, outcome);
    if outcome.is_some()
        && selected_exit_changed(
            old_selected,
            candidate.get("selectedServerId").and_then(Value::as_str),
        )
    {
        events.invalidate_unlock(state, proxy.status().running);
    }
}

/// Dropping the pipeline abandons network/provider futures and queued parser ownership.
/// Already-running CPU parsing is not claimed physically preempted; its result has no commit path.
async fn await_refresh_pipeline<T>(
    owner: &crate::runtime::subscription_refresh::SubscriptionRefreshOwner,
    provider_control: &ProviderResolveControl,
    deadline: std::time::Instant,
    pipeline: impl std::future::Future<Output = T>,
) -> Option<Result<T, tokio::time::error::Elapsed>> {
    tokio::select! {
        biased;
        () = owner.cancelled() => { provider_control.cancel(); None }
        outcome = tokio::time::timeout_at(deadline.into(), pipeline) => {
            if outcome.is_err() { provider_control.cancel(); }
            Some(outcome)
        },
    }
}

/// Publish only an invalidation signal, never a saved snapshot or runtime intent.
/// Native event listeners may read config synchronously. Release the token lock first;
/// a supersession after this check can only cause an extra reload of the latest disk state.
fn publish_subscription_metadata(
    token: &crate::runtime::subscription_refresh::SubscriptionRefreshToken,
    signal: impl FnOnce(),
) {
    if token.is_current() {
        signal();
    }
}

/// The real 304 transaction, shared with tests; no signal on failed/skipped persistence.
#[allow(clippy::too_many_arguments)]
fn refresh_not_modified_metadata(
    config: &crate::runtime::config::ConfigManager,
    subscription_id: &str,
    fetch_identity: &SubscriptionFetchIdentity,
    token: &crate::runtime::subscription_refresh::SubscriptionRefreshToken,
    egress_held: bool,
    user_info: Option<&Value>,
    etag: Option<&str>,
    last_modified: Option<&str>,
    signal: impl FnOnce(),
) -> Result<(), String> {
    let result = config.update(|cfg| {
        if !token.is_current() {
            return Decision::Skip(Err("subscription refresh superseded".to_owned()));
        }
        if let Err(error) = fetch_identity.check_current(cfg, subscription_id) {
            return Decision::Skip(Err(error));
        }
        if let Err(error) = forced_policy_admits(cfg, egress_held) {
            return Decision::Skip(Err(error));
        }
        let Some(s) = find_subscription_mut(cfg, subscription_id) else {
            return Decision::Skip(Err(format!("订阅不存在: {subscription_id}")));
        };
        s["lastUpdated"] = json!(current_iso());
        if let Some(value) = user_info {
            s["userInfo"] = value.clone();
        }
        if let Some(value) = etag {
            s["etag"] = json!(value);
        }
        if let Some(value) = last_modified {
            s["lastModified"] = json!(value);
        }
        Decision::Write(Ok(()))
    });
    match result {
        Ok((Ok(()), Some(_))) => {
            publish_subscription_metadata(token, signal);
            Ok(())
        }
        Ok((Err(error), None)) => Err(error),
        Ok(_) => unreachable!("not-modified subscription transaction must be consistent"),
        Err(error) => Err(format!("{error}")),
    }
}

/// Response identity is captured before await and checked under the configuration writer lock.
/// Labels, timestamps and unrelated preferences may change without invalidating a response.
#[derive(Debug, PartialEq, Eq)]
struct SubscriptionFetchIdentity {
    url: Option<String>,
    user_agent: String,
}

impl SubscriptionFetchIdentity {
    fn new(cfg: &Value, sub: &Value) -> Self {
        Self {
            url: sub.get("url").and_then(Value::as_str).map(str::to_owned),
            user_agent: resolve_subscription_ua(cfg, sub)
                .unwrap_or_else(crate::runtime::http::app_user_agent),
        }
    }

    fn check_current(&self, cfg: &Value, id: &str) -> Result<(), String> {
        let current = find_subscription(cfg, id).ok_or_else(|| format!("订阅不存在: {id}"))?;
        if self != &Self::new(cfg, &current) {
            return Err("拉取期间订阅 URL 或生效 UA 已变化，旧响应未写入，请重试更新".to_owned());
        }
        Ok(())
    }
}

/// Use the store's exact canonicalization before entering a mutating transaction.
/// A malformed edit must not be silently dropped by save-time sanitization.
fn normalized_subscription_update(subscription: Value) -> Result<Value, String> {
    let cleaned =
        polaris_store::sanitize_config(&json!({ "subscriptions": [subscription] }).to_string())
            .map_err(|_| "订阅字段校验失败".to_owned())?;
    cleaned["subscriptions"]
        .as_array()
        .filter(|subscriptions| subscriptions.len() == 1)
        .and_then(|subscriptions| subscriptions.first())
        .cloned()
        .ok_or_else(|| "订阅 id、名称和 URL 必须是非空字符串".to_owned())
}

fn subscription_url_changed(old: &Value, new: &Value) -> bool {
    old.get("url").and_then(Value::as_str) != new.get("url").and_then(Value::as_str)
}

/// 按 id 取订阅记录（只读克隆）。
fn find_subscription(cfg: &Value, id: &str) -> Option<Value> {
    cfg.get("subscriptions")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
        })
        .cloned()
}

/// 按 id 取订阅记录可变引用（元数据回写）。
fn find_subscription_mut<'a>(cfg: &'a mut Value, id: &str) -> Option<&'a mut Value> {
    cfg.get_mut("subscriptions")
        .and_then(Value::as_array_mut)?
        .iter_mut()
        .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
}

/// 200 路径回写 sub 元数据：lastUpdated + userInfo（有则写）+ etag/lastModified（**无条件**，L-3：
/// 服务端撤 validator 后不残留旧值致伪 304）+ hasProviders。
fn write_sub_metadata(
    cfg: &mut Value,
    id: &str,
    user_info: Option<&Value>,
    etag: Option<&str>,
    last_modified: Option<&str>,
    has_providers: bool,
) {
    let Some(s) = find_subscription_mut(cfg, id) else {
        return;
    };
    s["lastUpdated"] = json!(current_iso());
    if let Some(ui) = user_info {
        s["userInfo"] = ui.clone();
    }
    set_or_remove(s, "etag", etag);
    set_or_remove(s, "lastModified", last_modified);
    s["hasProviders"] = json!(has_providers);
}

/// 置键（`Some`）或删键（`None`）——L-3 无条件写验证器（含清除）。
fn set_or_remove(obj: &mut Value, key: &str, val: Option<&str>) {
    if let Some(o) = obj.as_object_mut() {
        match val {
            Some(v) => {
                o.insert(key.to_string(), json!(v));
            }
            None => {
                o.remove(key);
            }
        }
    }
}

/// 订阅节点对账结果计数。
#[derive(Default)]
struct ReconcileOutcome {
    added: usize,
    updated: usize,
    deleted: usize,
    blocked_by_local_detour: bool,
}

/// 节点稳定指纹（对账键）：通常为 `protocol|address|port|cred|network`（排除 name）。
/// Tailscale、IKEv2 与 MASQUE 采用各自的身份字段。
/// 上游 `SubscriptionService.serverFingerprint`。同一物理节点跨拉取指纹一致 → reconcile 命中。
///
/// 排除 name：订阅方常改名/调顺序，用 name 做键会把同一物理节点误判「删旧增新」→ id 抖动、
/// selectedServerId 丢失、本地编辑被清。cred（uuid / password / 嵌套 ss·ssh password / username /
/// wg peerPublicKey）区分同 host:port 并列节点；network 维度区分同 host:port:cred 但传输不同的节点。
///
/// **与 net-stack `server_fingerprint(&ServerConfig)` 是同一公式的 json 侧**——作用于 `Value`（对账两侧
/// 均为 camelCase JSON），由 `reconcile_tests::fingerprint_matches_net_stack_typed` 跨类型等价单测锁定。
fn node_fingerprint(v: &Value) -> String {
    let protocol = v
        .get("protocol")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if protocol == "tailscale" {
        let ts = v.get("tailscaleSettings");
        let source_tag = ts
            .and_then(|s| s.get("sourceTag"))
            .and_then(Value::as_str)
            .or_else(|| v.get("name").and_then(Value::as_str))
            .unwrap_or("");
        return polaris_net_stack::subscription::tailscale_fingerprint(
            v.get("providerName").and_then(Value::as_str),
            source_tag,
            ts.and_then(|s| s.get("controlUrl")).and_then(Value::as_str),
        );
    }
    let address = v.get("address").and_then(Value::as_str).unwrap_or("");
    let port = v.get("port").and_then(Value::as_u64).unwrap_or(0);
    if protocol == "ikev2-client" {
        let settings = v
            .get("ikev2ClientSettings")
            .cloned()
            .and_then(|settings| serde_json::from_value(settings).ok());
        return polaris_net_stack::subscription::ikev2_fingerprint(
            address,
            u16::try_from(port).unwrap_or_default(),
            settings.as_ref(),
        );
    }
    if protocol == "masque-client" {
        return polaris_net_stack::subscription::masque_fingerprint(
            address,
            u16::try_from(port).unwrap_or_default(),
            v.get("username").and_then(Value::as_str),
            v.get("password").and_then(Value::as_str),
        );
    }
    let network = v
        .get("network")
        .and_then(Value::as_str)
        .unwrap_or("tcp")
        .to_ascii_lowercase();
    let cred = node_cred(v);
    format!("{protocol}|{address}|{port}|{cred}|{network}")
}

/// Match mesh rows within their provider and immutable source identity. A local
/// label is never evidence of the same Tailscale account or WireGuard peer.
fn node_refresh_key(value: &Value) -> Option<String> {
    let key = match value["protocol"].as_str() {
        Some("tailscale") => {
            value["tailscaleSettings"]["sourceTag"]
                .as_str()
                .filter(|tag| !tag.is_empty())?;
            node_fingerprint(value)
        }
        Some("wireguard") => {
            let settings = &value["wireguardSettings"];
            let peer = settings["peerPublicKey"]
                .as_str()
                .filter(|key| !key.is_empty())?;
            let address = value["address"]
                .as_str()
                .filter(|address| !address.is_empty())?;
            let port = value["port"].as_u64().filter(|port| *port != 0)?;
            format!(
                "wireguard:{}",
                serde_json::to_string(&(
                    value["providerName"].as_str(),
                    address,
                    port,
                    peer,
                    settings["privateKey"].as_str(),
                ))
                .expect("WireGuard identity serializes")
            )
        }
        _ => node_fingerprint(value),
    };
    Some(key)
}

/// Exact refresh identity. Local inbound authorization is not provider data; exclude
/// it from comparison and restore it only after a source node has matched.
fn node_generation_identity(value: &Value) -> Option<String> {
    let mut node: ServerConfig = serde_json::from_value(value.clone()).ok()?;
    node.mesh_inbound_policy = None;
    if node.protocol == polaris_config_engine::user_config::server_config::Protocol::Tailscale {
        // Tailscale identity owns account state; its mutable local/runtime settings
        // must not split the provider/sourceTag/control identity.
        Some(node_fingerprint(value))
    } else {
        Some(polaris_net_stack::subscription::server_generation_identity(
            &node,
        ))
    }
}

/// Only a matched Tailscale source can inherit local account authorization and runtime policy.
/// The source tag and control URL remain fresh subscription data; changing either creates a new ID.
fn preserve_tailscale_local_settings(new: &mut Value, old: &Value) {
    if new.get("protocol").and_then(Value::as_str) != Some("tailscale") {
        return;
    }
    let Some(new_obj) = new.as_object_mut() else {
        return;
    };
    if let Some(old_settings) = old.get("tailscaleSettings").and_then(Value::as_object) {
        let settings = new_obj
            .entry("tailscaleSettings")
            .or_insert_with(|| serde_json::json!({}));
        if let Some(settings) = settings.as_object_mut() {
            for key in TAILSCALE_SUBSCRIPTION_LOCAL_SETTINGS {
                if let Some(value) = old_settings.get(*key) {
                    settings.insert((*key).into(), value.clone());
                }
            }
        }
    }
    if let Some(value) = old.get("bindInterface") {
        new_obj.insert("bindInterface".into(), value.clone());
    }
}

/// 凭据落点（上游 `cred` 链）：uuid → password → shadowsocksSettings.password → username →
/// sshSettings.password → wireguardSettings.peerPublicKey → tailcatSettings.serverPublicKey，
/// 首个非空即取（空串视缺）。
fn node_cred(v: &Value) -> String {
    let pick = |val: Option<&Value>| {
        val.and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    pick(v.get("uuid"))
        .or_else(|| pick(v.get("password")))
        .or_else(|| pick(v.get("shadowsocksSettings").and_then(|s| s.get("password"))))
        .or_else(|| pick(v.get("username")))
        .or_else(|| pick(v.get("sshSettings").and_then(|s| s.get("password"))))
        .or_else(|| {
            pick(
                v.get("wireguardSettings")
                    .and_then(|s| s.get("peerPublicKey")),
            )
        })
        .or_else(|| {
            pick(
                v.get("tailcatSettings")
                    .and_then(|s| s.get("serverPublicKey")),
            )
        })
        .unwrap_or_default()
}

/// 兜底出口候选选择（上游 `pickViableFallbackExit`，main 侧无 latency → 取首个可用候选）。
///
/// 候选须过可用性谓词——排 subnet-only 组网节点（WG allowInternet:false 带网段 / TS 无 exitNode），
/// 否则重启后公网流量静默走 direct = VPN 语义泄漏（#291）。返回首个「可反序列化 + 承载全隧道 + 可路由」
/// 节点 id；全不可用 → `None`（调用方置 `DIRECT_SERVER_ID` 哨兵 = 显式可见直连，非裸 null）。
///
/// **注**：完整 `isServerComplete` 字段校验属 nodes-servers 域（另有专项）；此处用 config-engine 既有
/// `mesh_node_carries_full_tunnel` + `!is_mesh_node_unroutable` 覆盖 #291 泄漏面（组网节点承载性），
/// 结构完整性以「可反序列化为 ServerConfig」近似。
fn pick_viable_fallback_exit(servers: &[Value]) -> Option<String> {
    for s in servers {
        let Some(id) = s
            .get("id")
            .and_then(Value::as_str)
            .filter(|i| !i.is_empty())
        else {
            continue;
        };
        if is_viable_fallback_exit(s) {
            return Some(id.to_string());
        }
    }
    None
}

pub(crate) fn is_viable_fallback_exit(server: &Value) -> bool {
    serde_json::from_value::<ServerConfig>(server.clone()).is_ok_and(|server| {
        !is_mesh_node_unroutable(&server) && mesh_node_carries_full_tunnel(&server)
    })
}

/// partial（provider 瞬时失败）时，这个「已下架」的存量节点是否**保留**（provider 级精确 merge-back）。
/// 上游 `SubscriptionService.leftoverToKeep` 1:1。
///
/// 三条规则，顺序即优先级：
/// 1. `failed_providers` 为空 —— 失败 provider 名未知（整订阅级失败兜底）→ **全保留**，退回旧的整订阅
///    merge-only（宁滞留不误删）；
/// 2. 节点无 `providerName`（迁移前存量 / 主正文内联 `proxies` / 非 Clash 订阅）—— 没有归属信息可判，
///    **保守保留**；
/// 3. 否则仅保留**失败** provider 名下的 —— 成功 provider 名下的下架是真下架，正常删除。
///
/// 规则 3 是本函数存在的理由：此前 partial 一律整订阅 merge-only，某个 provider 503 会连带让**成功**
/// provider 名下的真下架节点无限滞留在列表里（且 `deletedServers` 恒 0，前端看不出）。
fn leftover_survives_partial(node: &Value, failed_providers: &[String]) -> bool {
    if failed_providers.is_empty() {
        return true;
    }
    match node
        .get("providerName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        None => true,
        Some(name) => failed_providers.iter().any(|f| f == name),
    }
}

/// Compare effective node fields without cloning large subscriptions. Tracking a
/// changed source value beneath a local override does not need a Core apply.
fn node_content_eq(left: &Value, right: &Value) -> bool {
    const METADATA: [&str; 4] = ["id", "createdAt", "updatedAt", SUBSCRIPTION_MESH_SOURCE];
    match (left.as_object(), right.as_object()) {
        (Some(left), Some(right)) => {
            let stable_len = |obj: &serde_json::Map<String, Value>| {
                obj.keys()
                    .filter(|key| !METADATA.contains(&key.as_str()))
                    .count()
            };
            stable_len(left) == stable_len(right)
                && left.iter().all(|(key, value)| {
                    METADATA.contains(&key.as_str()) || right.get(key) == Some(value)
                })
        }
        _ => left == right,
    }
}

/// 订阅刷新删掉当前出口之后的改选，自动选择意图下的那一步：`old_selected` 已不在 `cfg.servers`
/// 里（对账刚把出口换成了不分订阅的兜底）时，改取 `preferred(cfg)` 给出的节点 —— 意图指向的
/// 订阅里仍存在且未改动的最优候选。`preferred` 给不出、或给出的节点不在配置里，则保留兜底。
/// 返回改选到的节点 id。意图本身不动：这是系统代选，不是用户的选择。
fn prefer_auto_exit_after_removal(
    cfg: &mut Value,
    old_selected: Option<&str>,
    preferred: impl FnOnce(&Value) -> Option<String>,
) -> Option<String> {
    let exists = |cfg: &Value, id: &str| {
        cfg.get("servers")
            .and_then(Value::as_array)
            .is_some_and(|servers| {
                servers
                    .iter()
                    .any(|server| server.get("id").and_then(Value::as_str) == Some(id))
            })
    };
    let old = old_selected.filter(|id| !id.is_empty() && !is_sentinel_selection(Some(id)))?;
    if exists(cfg, old) || cfg.get("selectedServerId").and_then(Value::as_str) == Some(old) {
        return None;
    }
    let preferred = preferred(cfg).filter(|id| exists(cfg, id))?;
    cfg.as_object_mut()?
        .insert("selectedServerId".to_string(), json!(preferred));
    Some(preferred)
}

/// 订阅刷新改了出口、而自动选择意图在：把这次系统代选记进选择状态（落在订阅内记一次换点；
/// 落在订阅外不记，状态读取时会标出出口不在订阅内）。意图是手动时什么都不做。
pub(crate) fn record_auto_exit_after_removal(
    proxy: &ProxyRuntime,
    cfg: &Value,
    old_selected: Option<&str>,
    outcome: Option<SwitchOutcome>,
) {
    let Some(subscription) = polaris_store::selection_intent_subscription(cfg) else {
        return;
    };
    let new_selected = cfg.get("selectedServerId").and_then(Value::as_str);
    if !selected_exit_changed(old_selected, new_selected) {
        return;
    }
    // A stopped, stale, queued, deferred or failed Apply did not move the live exit.
    // NoOp/Unchanged did not perform a new switch either.
    if !matches!(outcome, Some(SwitchOutcome::HotSwitched)) {
        return;
    }
    let landed = new_selected.and_then(|id| {
        cfg.get("servers")
            .and_then(Value::as_array)?
            .iter()
            .find(|server| server.get("id").and_then(Value::as_str) == Some(id))
            .filter(|server| {
                server.get("subscriptionId").and_then(Value::as_str) == Some(subscription)
            })
            .map(|server| {
                let name = server.get("name").and_then(Value::as_str).unwrap_or(id);
                (id.to_string(), name.to_string())
            })
    });
    match landed {
        Some((to_id, to_name)) => {
            log::info!("自动选择：订阅刷新删掉了胜出节点，改选同订阅的 {to_name}");
            proxy.auto_select_record(SwitchRecord {
                at: crate::runtime::subscription_scheduler::now_ms(),
                leg: Leg::Select,
                cause: Cause::WinnerRemoved,
                from_id: old_selected.map(str::to_string),
                from_name: None,
                to_id,
                to_name,
                from_latency_ms: None,
                to_latency_ms: None,
                unverified: None,
            });
        }
        None => {
            log::warn!(
                "自动选择：订阅刷新删掉了胜出节点，订阅 {subscription} 里没有可用候选，出口沿用兜底"
            );
        }
    }
}

/// 破坏性对账：以拉取的新节点集为准，对本订阅节点做差集（add/update/remove），
/// **他订阅节点与自建节点（subscriptionId 不匹配）一律不动**。
///
/// 命中（完整身份优先；原始粗键桶双方唯一时兼容更新）：保留原 `id`、`createdAt` 和同源的本地设置，
/// 其余字段以新拉取为准。选中节点被删 → `selectedServerId` 置 `pick_viable_fallback_exit ?? DIRECT`
/// 哨兵（**绝不裸 null**，避 generate 回归 + 不静默泄漏，对齐 上游 手动/自动路径 F14 reselect）。
///
/// `merge_only=true`（provider transient 失败）→ **provider 级精确** merge-back（上游
/// `SubscriptionService.leftoverToKeep`，见 [`leftover_survives_partial`]）：只保留「失败 provider 名下 +
/// 无归属」的下架节点，**成功 provider 名下的真下架节点照常删除**。`failed_providers` 为空（失败名未知）
/// → 退回旧的整订阅级 merge-only（全保留、`deleted=0`）。被保留的节点不计入 `deleted`。
fn reconcile_subscription_servers(
    cfg: &mut Value,
    sub_id: &str,
    new_servers: Vec<ServerConfig>,
    merge_only: bool,
    failed_providers: &[String],
) -> ReconcileOutcome {
    use std::collections::{HashMap, VecDeque};

    let new_vals: Vec<Value> = new_servers
        .into_iter()
        .filter_map(|s| serde_json::to_value(s).ok())
        .map(|mut value| {
            // 本地设备入站授权不来自订阅服务器。匹配旧节点时仅从旧盘值恢复。
            if let Some(obj) = value.as_object_mut() {
                obj.remove("meshInboundPolicy");
            }
            value
        })
        .collect();

    let existing: Vec<Value> = cfg
        .get("servers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    // 分区：本订阅节点 vs 其他（其他原样保留）。
    let (this_sub, mut others): (Vec<Value>, Vec<Value>) = existing
        .into_iter()
        .partition(|s| s.get("subscriptionId").and_then(Value::as_str) == Some(sub_id));

    // Compare dependency structure, not ephemeral imported IDs. Include unrelated
    // persisted nodes for existing local references, in a separate ID namespace.
    let old_sources: Vec<_> = this_sub.iter().map(subscription_mesh_source).collect();
    let old_keys: Vec<_> = old_sources
        .iter()
        .map(|node| node_refresh_key(node))
        .collect();
    let new_keys: Vec<_> = new_vals.iter().map(node_refresh_key).collect();
    let graph_node = |value: &Value| {
        let id = value
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let detour = value
            .get("detour")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut projection = value.clone();
        if let Some(object) = projection.as_object_mut() {
            object.remove("detour");
        }
        // Unparseable nodes retain an exact serialized signature rather than
        // masquerading as a valid source node with an empty identity.
        let signature = node_generation_identity(&projection)
            .unwrap_or_else(|| format!("invalid:{}", projection));
        let signature = if value["protocol"] == "wireguard" {
            // Exact generation identity already includes the peer, client key and PSK.
            // Keep the provider namespace without duplicating that key material.
            serde_json::to_string(&(value["providerName"].as_str(), signature))
                .expect("WireGuard graph signature serializes")
        } else {
            signature
        };
        (id, signature, detour)
    };
    let classes = polaris_net_stack::subscription::dependency_identity_classes(&[
        old_sources
            .iter()
            .map(|node| graph_node(node))
            .chain(others.iter().map(graph_node))
            .collect(),
        new_vals.iter().map(graph_node).collect(),
    ]);
    let old_classes = &classes[0];
    let new_classes = &classes[1];

    // Reserve every exact match before considering legacy compatibility. A one-pass
    // coarse FIFO can steal B's ID for changed A before reaching unchanged B.
    let mut exact: HashMap<usize, VecDeque<usize>> = HashMap::new();
    let mut old_coarse: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut new_coarse: HashMap<&str, usize> = HashMap::new();
    let mut new_exact: HashMap<usize, usize> = HashMap::new();
    for (index, key) in old_keys.iter().enumerate() {
        let Some(key) = key else { continue };
        old_coarse.entry(key).or_default().push(index);
        if let Some(class) = old_classes[index] {
            exact.entry(class).or_default().push_back(index);
        }
    }
    for (index, key) in new_keys.iter().enumerate() {
        let Some(key) = key else { continue };
        *new_coarse.entry(key).or_default() += 1;
        if let Some(class) = new_classes[index] {
            *new_exact.entry(class).or_default() += 1;
        }
    }
    let mut matches = vec![None; new_vals.len()];
    for (index, key) in new_keys.iter().enumerate() {
        let (Some(key), Some(class)) = (key.as_deref(), new_classes[index]) else {
            continue;
        };
        let Some(candidates) = exact.get_mut(&class) else {
            continue;
        };
        // A Tailscale source owns one account state. Distinct WireGuard source
        // variants may match only when the exact graph witnesses are unambiguous.
        if key.starts_with("tailscale:")
            && (new_coarse.get(key) != Some(&1)
                || old_coarse.get(key).is_none_or(|nodes| nodes.len() != 1))
            || key.starts_with("wireguard:")
                && (candidates.len() != 1 || new_exact.get(&class) != Some(&1))
        {
            continue;
        }
        matches[index] = candidates.pop_front();
    }
    let reserved: std::collections::HashSet<usize> = matches.iter().flatten().copied().collect();
    for (index, key) in new_keys.iter().enumerate() {
        let Some(key) = key.as_deref() else { continue };
        if matches[index].is_some() {
            continue;
        }
        // Only ORIGINAL singleton buckets can inherit the existing compatibility
        // contract (e.g. provider-side tuning). Remaining ambiguous nodes never guess.
        if new_coarse.get(key) == Some(&1) {
            if let Some(indices) = old_coarse.get(key).filter(|indices| indices.len() == 1) {
                let old_index = indices[0];
                if !reserved.contains(&old_index) {
                    matches[index] = Some(old_index);
                }
            }
        }
    }
    let mut old_nodes: Vec<Option<Value>> = this_sub.into_iter().map(Some).collect();

    // All matches are reserved before any edge is rewritten. Provider leftovers
    // already carry stable IDs and are left untouched by this imported-ID map.
    let imported_to_final: HashMap<String, String> = new_vals
        .iter()
        .zip(&matches)
        .filter_map(|(new, matched)| {
            let imported = new.get("id")?.as_str()?;
            let final_id = matched
                .and_then(|index| old_nodes[index].as_ref())
                .and_then(|old| old.get("id"))
                .and_then(Value::as_str)
                .unwrap_or(imported);
            Some((imported.to_owned(), final_id.to_owned()))
        })
        .collect();

    let mut reconciled: Vec<Value> = Vec::with_capacity(new_vals.len());
    let mut source_updates = HashMap::new();
    let (mut added, mut updated) = (0usize, 0usize);
    for (mut nv, matched_index) in new_vals.into_iter().zip(matches) {
        if let Some(target) = nv
            .get("detour")
            .and_then(Value::as_str)
            .and_then(|id| imported_to_final.get(id))
            .cloned()
        {
            nv.as_object_mut()
                .expect("serialized ServerConfig")
                .insert("detour".into(), Value::String(target));
        }
        let matched = matched_index.and_then(|index| old_nodes[index].take());
        if let Some(old) = matched {
            // 命中 → 保留稳定 id + 原 createdAt。
            if let Some(nobj) = nv.as_object_mut() {
                if let Some(oid) = old.get("id").cloned() {
                    nobj.insert("id".to_string(), oid);
                }
                if let Some(created) = old.get("createdAt").cloned() {
                    nobj.insert("createdAt".to_string(), created);
                }
                if let Some(policy) = old.get("meshInboundPolicy").cloned() {
                    nobj.insert("meshInboundPolicy".to_string(), policy);
                }
            }
            preserve_subscription_mesh_overrides(&mut nv, &old);
            preserve_tailscale_local_settings(&mut nv, &old);
            if !node_content_eq(&nv, &old) {
                updated += 1;
            } else if merge_only
                && nv.get(SUBSCRIPTION_MESH_SOURCE) != old.get(SUBSCRIPTION_MESH_SOURCE)
            {
                if let Some(id) = nv["id"].as_str() {
                    source_updates.insert(id.to_owned(), nv.get(SUBSCRIPTION_MESH_SOURCE).cloned());
                }
            }
        } else {
            added += 1;
        }
        reconciled.push(nv);
    }

    // Unconsumed old records retain their original order for deterministic partial-provider merge-back.
    let leftover: Vec<Value> = old_nodes.into_iter().flatten().collect();
    let leftover_total = leftover.len();
    // merge_only（provider 部分失败）→ 按 provider 精确挑保留项；否则 leftover 整体即删除集。
    let kept: Vec<Value> = if merge_only {
        leftover
            .into_iter()
            .filter(|s| leftover_survives_partial(s, failed_providers))
            .collect()
    } else {
        Vec::new()
    };
    // 报给前端的 deleted = **实际**删掉的（= leftover 总数 − 被 merge-back 保留的）。
    // 此前 merge_only 恒 0，把「成功 provider 下架了 3 个节点」谎报成「无变化」。
    let deleted = leftover_total.saturating_sub(kept.len());
    let outcome = ReconcileOutcome {
        added,
        updated,
        deleted,
        blocked_by_local_detour: false,
    };
    // A partial snapshot without effective changes can advance matched source
    // values. It still cannot reorder or select saved nodes.
    if merge_only && added == 0 && updated == 0 && deleted == 0 {
        if !source_updates.is_empty() {
            for row in cfg["servers"].as_array_mut().into_iter().flatten() {
                if row["subscriptionId"] != sub_id {
                    continue;
                }
                if let Some(update) = row["id"].as_str().and_then(|id| source_updates.remove(id)) {
                    if let Some(row) = row.as_object_mut() {
                        match update {
                            Some(source) => row.insert(SUBSCRIPTION_MESH_SOURCE.into(), source),
                            None => row.remove(SUBSCRIPTION_MESH_SOURCE),
                        };
                    }
                }
            }
        }
        return outcome;
    }

    others.extend(reconciled);
    others.extend(kept); // provider 级 merge-back：失败 provider / 无归属的存量保留
    if deleted != 0 {
        let remaining_ids: std::collections::HashSet<_> =
            others.iter().filter_map(|row| row["id"].as_str()).collect();
        // Confirm the target existed and was eligible before this refresh.
        // Missing pre-existing targets and provider-declared links follow their existing paths.
        if others.iter().any(|row| {
            row[SUBSCRIPTION_MESH_SOURCE]["fields"]
                .get("detour")
                .is_some()
                && row["detour"].as_str().is_some_and(|target| {
                    !target.is_empty()
                        && !remaining_ids.contains(target)
                        && valid_detour(cfg, row["id"].as_str().unwrap_or_default(), target)
                })
        }) {
            return ReconcileOutcome {
                blocked_by_local_detour: true,
                ..ReconcileOutcome::default()
            };
        }
    }
    if let Some(o) = cfg.as_object_mut() {
        o.insert("servers".to_string(), Value::Array(others));
    }

    // 悬挂 selectedServerId：按**实际结果 id 集**校验，仅当选中 id 真不在最终 servers 才兜底。
    // 此前按「指纹缺失」判：碰撞丢 id 时选中项指纹仍在却指向已消失 id → 漏判、留悬空引用。直连哨兵
    // direct / block 哨兵与空值不是节点 id，不参与存在性校验（否则会被误兜底）。
    let selected = cfg
        .get("selectedServerId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let Some(sid) = selected {
        if !sid.is_empty() && !is_sentinel_selection(Some(&sid)) {
            let fallback = cfg
                .get("servers")
                .and_then(Value::as_array)
                .and_then(|servers| {
                    let still_exists = servers
                        .iter()
                        .any(|s| s.get("id").and_then(Value::as_str) == Some(sid.as_str()));
                    (!still_exists).then(|| {
                        // F14 逃死节点：选可用兜底出口逃离已下架的选中节点；全不可用 → direct 哨兵。
                        // **绝不裸 null**（避 generate `Selected server not found` 回归 + 不静默泄漏）。
                        pick_viable_fallback_exit(servers)
                            .unwrap_or_else(|| DIRECT_SERVER_ID.to_string())
                    })
                });
            if let Some(fallback) = fallback {
                if let Some(o) = cfg.as_object_mut() {
                    o.insert("selectedServerId".to_string(), json!(fallback));
                }
            }
        }
    }

    outcome
}

/// 订阅预检核心（**生产与门共用同一份**）：拉取 → 解析 → 节点计数，产出前端 `SubscriptionPreviewResult`。
///
/// 泛型注入 `client`/`lookup`：
/// - **生产**：`client = state.http()`（真 reqwest）、`lookup = SystemDnsLookup`（真系统解析）；
/// - **组合面门**：`client = 真 HttpRuntime`（resolve 钉到回环）、`lookup = 真 SystemDnsLookup`（解析真公网 hostname）。
///
/// §K7.1 纪律：门必须驱动**这个函数**（生产唯一路径），不得只测 mock HttpClient。
/// 复用 [`fetch_parse_resolve`]（含 provider 编排，与 updateServers 同一份）→ 节点计数（含 provider 节点）。
pub(crate) async fn preview_core<L: DnsLookup>(
    client: Arc<HttpRuntime>,
    lookup: &L,
    url: &str,
    via_proxy: bool,
    user_agent: Option<&str>,
    parse_executor: Arc<SubscriptionParseExecutor>,
    operation_deadline: std::time::Instant,
) -> Value {
    // subscription_id 传空串（预检不建订阅记录）；conditional=None（无 sub 无验证器）；
    // progress=None（还没有订阅记录可归属，见 `fetch_parse_resolve` 的 `progress` 文档）。
    let pipeline = fetch_parse_resolve(
        client,
        lookup,
        url,
        "",
        via_proxy,
        user_agent,
        None,
        None,
        None,
        parse_executor,
        operation_deadline,
    );
    match tokio::time::timeout_at(operation_deadline.into(), pipeline).await {
        Ok(Ok(outcome)) => {
            // 解析：0 节点 → errorKind:'empty'（与本地导入的零节点处理一致，防空集删存量）。
            let node_count = outcome.servers.len();
            if node_count == 0 {
                let detail = outcome
                    .warnings
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "解析得到 0 个可用节点".to_string());
                return json!({ "ok": false, "errorKind": "empty", "message": detail });
            }
            json!({ "ok": true, "nodeCount": node_count })
        }
        Ok(Err(err_value)) => err_value,
        Err(_) => operation_timeout_error(),
    }
}

/// 上游 `SUBSCRIPTION_PREVIEW`：新增订阅前预检（拉取+解析 URL，不写 config）。
///
/// **已接线**（2026-07-16）：注入 `runtime/http.rs` 传输层单点 → `preview_core` → 拉取+解析。
/// 返回形态对齐前端 `SubscriptionPreviewResult`（`ui/src/shared/subscription-preview.ts`）。
///
/// renderer 的 `via_proxy` 只表示新订阅在 `follow` 档的偏好；全局 `proxy/direct` 覆盖与专用
/// **subscription-update-in** 后端路由是否真的经节点，都由后端配置判定。强制代理档不可用时
/// fail-closed；follow 偏好不可用时才允许回落直连。
pub(crate) async fn preview_native_subscription(
    state: &AppRuntime,
    url: &str,
    via_proxy: bool,
    user_agent: &str,
) -> Value {
    let operation_deadline = std::time::Instant::now() + SUBSCRIPTION_OPERATION_TIMEOUT;
    let cfg = match state.config().load_full() {
        Ok(cfg) => cfg,
        Err(error) => {
            return json!({
                "ok": false,
                "errorKind": "unknown",
                "message": format!("无法读取后端订阅策略: {error}"),
            });
        }
    };
    // `viaProxy` is only the draft subscription's follow-mode preference. The backend still owns
    // the global direct/proxy override and the effective core-route decision; a renderer cannot
    // claim that the request is proxied merely by setting this boolean.
    let draft = json!({
        "updateViaProxy": via_proxy,
        "userAgent": user_agent,
    });
    let want_proxy = want_proxy_for_sub(&cfg, &draft);
    let forced_proxy = proxy_policy_is_forced(&cfg);
    let effective_user_agent = resolve_subscription_ua(&cfg, &draft);
    let lookup = SystemDnsLookup;
    let (client, via_effective, egress) = select_fetch_client(
        state,
        backend_subscription_route_uses_proxy(&cfg),
        want_proxy,
    )
    .await;
    let forced_unavailable = || {
        json!({
            "ok": false,
            "errorKind": "unknown",
            "message": "全局策略要求订阅经代理预检，但当前后端路由不是可用代理；已中止且未直连",
        })
    };
    if forced_proxy && egress.is_none() {
        return forced_unavailable();
    }
    let forced_egress = egress.as_ref().filter(|_| forced_proxy);
    let preview = preview_core(
        client,
        &lookup,
        url,
        via_effective,
        effective_user_agent.as_deref(),
        Arc::clone(state.subscription_parse()),
        operation_deadline,
    );
    let Some(result) = fetch_unless_egress_revoked(forced_egress, None, preview).await else {
        log::warn!("订阅预检中止：拉取期间代理出口被改写，强制经代理下不返回结果");
        return forced_unavailable();
    };
    // Re-read the policy: a preview that started under `follow` is withheld once it is forced.
    let forced_now = state
        .config()
        .load_full()
        .map_or(true, |latest| proxy_policy_is_forced(&latest));
    if !refresh_egress_holds(forced_proxy || forced_now, egress.as_ref(), |egress| {
        state.proxy().subscription_egress_still(egress)
    }) {
        return forced_unavailable();
    }
    result
}

/// 上游 `LOCAL_IMPORT_PARSE`：本地导入解析（文件/文本 → 节点预览，不联网）。
///
/// 接 net-stack [`polaris_net_stack::subscription::parse_subscription_bundle_limited`]
/// （纯逻辑，无 I/O）：Clash YAML / base64 / url-list 三路分发。产出对齐前端
/// `ImportParseResult`（`ui/src/shared/types.ts:254`）。
///
/// **本地导入的节点是「自建」节点** → 不带 `subscriptionId`（前端契约注释明示）：故 subscription_id
/// 传空串后剥离该字段。`subscriptions[]` 仅来自 Clash proxy-providers（不联网拉取），当前 net-stack
/// 的 provider 编排属拉取层 → 恒空，见下方注释。
///
/// 体积闸（10 MB，与 上游 `MAX_BODY_BYTES` 同口径）：防超大文件 / YAML 锚点炸弹经 IPC 进主进程 OOM。
pub(crate) async fn parse_native_local_import(
    state: &AppRuntime,
    text: String,
    lang: Lang,
) -> ApiResponse<Value> {
    let executor = Arc::clone(state.subscription_parse());
    let input_bytes = text.len();
    let task =
        match executor.submit_weighted(input_bytes, move || parse_local_import_owned(lang, text)) {
            Ok(task) => task,
            Err(error) => return ApiResponse::err(error.to_string()),
        };
    match tokio::time::timeout(SUBSCRIPTION_OPERATION_TIMEOUT, task.result()).await {
        Ok(Ok(response)) => response,
        Ok(Err(error)) => ApiResponse::err(error.to_string()),
        Err(_) => ApiResponse::err(t(lang, key::NATIVE_IMPORT_TIMEOUT)),
    }
}

fn local_import_warning(
    lang: Lang,
    warning: &polaris_net_stack::clash_parser::ImportWarning,
) -> String {
    use polaris_net_stack::clash_parser::ImportWarningKind as Notice;
    let key = match warning.kind {
        Notice::IgnoredFields => key::NATIVE_IMPORT_IGNORED_FIELDS,
        Notice::UnsupportedOutbound => key::NATIVE_IMPORT_UNSUPPORTED_OUTBOUND,
        Notice::UnsupportedTransport => key::NATIVE_IMPORT_UNSUPPORTED_TRANSPORT,
        Notice::InvalidOutbound => key::NATIVE_IMPORT_INVALID_OUTBOUND,
        Notice::UnsupportedEndpoint => key::NATIVE_IMPORT_UNSUPPORTED_ENDPOINT,
        Notice::WireGuardPeers => key::NATIVE_IMPORT_WIRE_GUARD_PEERS,
        Notice::OpenVpnRemotes => key::NATIVE_IMPORT_OPEN_VPN_REMOTES,
        Notice::WireGuardFields => key::NATIVE_IMPORT_WIRE_GUARD_FIELDS,
        Notice::MasqueSettings => key::NATIVE_IMPORT_MASQUE_SETTINGS,
        Notice::VpnSettings => key::NATIVE_IMPORT_VPN_SETTINGS,
        Notice::TailscaleInterface => key::NATIVE_IMPORT_TAILSCALE_INTERFACE,
        Notice::TailscalePath => key::NATIVE_IMPORT_TAILSCALE_PATH,
        Notice::TailscaleField => key::NATIVE_IMPORT_TAILSCALE_FIELD,
        Notice::TailscaleUdp => key::NATIVE_IMPORT_TAILSCALE_UDP,
        Notice::TailscalePort => key::NATIVE_IMPORT_TAILSCALE_PORT,
        Notice::TailscaleSsh => key::NATIVE_IMPORT_TAILSCALE_SSH,
        Notice::TailscaleExit => key::NATIVE_IMPORT_TAILSCALE_EXIT,
        Notice::TailscaleDuplicate => key::NATIVE_IMPORT_TAILSCALE_DUPLICATE,
        Notice::NaiveTrust => key::NATIVE_IMPORT_NAIVE_TRUST,
        Notice::NaiveInlineCa => key::NATIVE_IMPORT_NAIVE_INLINE_CA,
        Notice::InvalidPin => key::NATIVE_IMPORT_INVALID_PIN,
        Notice::TransportIgnored => key::NATIVE_IMPORT_TRANSPORT_IGNORED,
        Notice::VisionTransport => key::NATIVE_IMPORT_VISION_TRANSPORT,
        Notice::InvalidDetour => key::NATIVE_IMPORT_INVALID_DETOUR,
        Notice::CustomDetour => key::NATIVE_IMPORT_CUSTOM_DETOUR,
        Notice::DetourRejected => key::NATIVE_IMPORT_DETOUR_REJECTED,
        Notice::ClashMasque => key::NATIVE_IMPORT_CLASH_MASQUE,
        Notice::ClashSkipped => key::NATIVE_IMPORT_CLASH_SKIPPED,
        Notice::ClashFailed => key::NATIVE_IMPORT_CLASH_FAILED,
        Notice::XrayUnsupported => key::NATIVE_IMPORT_XRAY_UNSUPPORTED,
        Notice::XrayHeaders => key::NATIVE_IMPORT_XRAY_HEADERS,
        Notice::XrayNetwork => key::NATIVE_IMPORT_XRAY_NETWORK,
        Notice::InvalidLink => key::NATIVE_IMPORT_INVALID_LINK,
        Notice::IgnoredObfs => key::NATIVE_IMPORT_IGNORED_OBFS,
        Notice::InvalidShadowTls => key::NATIVE_IMPORT_INVALID_SHADOW_TLS,
        Notice::Diagnostic => return warning.detail.clone(),
    };
    t(lang, key).replace("{{detail}}", &warning.detail)
}

/// 本地导入只解析已读入的正文，不访问运行时、修改配置或提交文件。
/// [`SubscriptionParseExecutor`] 调用，unit tests 可直接覆盖此函数。
fn parse_local_import_owned(lang: Lang, text: String) -> ApiResponse<Value> {
    let trimmed = text.trim();
    if trimmed.len() as u64 > LOCAL_IMPORT_MAX_BYTES {
        return ApiResponse::err(t(lang, key::NATIVE_IMPORT_LARGE));
    }

    let now = current_iso();
    let mut id_gen = new_uuid;
    // subscription_id 传空串：本地导入产出自建节点，下方剥离该字段（不归属任何订阅）。
    // `LocalFile`：内容是用户自己的文件/粘贴 ⇒ 未建模 type 透传为 custom 逃生舱
    // （上游 `parseLocalContent` 的 `makeCustomNode` 腿，见 [`ImportOrigin`]）。
    let bundle = match polaris_net_stack::subscription::parse_subscription_bundle_limited(
        trimmed,
        "",
        &now,
        &mut id_gen,
        ImportOrigin::LocalFile,
        SubscriptionParseLimits::default(),
    ) {
        Ok(bundle) => bundle,
        Err(error) => return ApiResponse::err(error),
    };
    let format = bundle.format;
    let parsed = bundle.parsed;
    // 「不支持协议 → 透传为 custom」的条数。**由产物派生而非解析器另报一个计数**：契约
    // （`ui/src/contracts/types.ts` `ImportParseResult.stats.unsupported`）的定义就是
    // 「imported 里已透传为 custom 的数量」，派生使二者恒等而非靠两处各自加对；且解析管线里
    // 只有 sing-box 这条腿会产出 `Protocol::Custom`（clash / xray / share-link 三个解析器
    // grep 零命中）。
    let unsupported = parsed
        .servers
        .iter()
        .filter(|s| s.protocol == Protocol::Custom)
        .count();

    let nodes: Vec<Value> = parsed
        .servers
        .iter()
        .filter_map(|s| serde_json::to_value(s).ok())
        .map(|mut v| {
            if let Some(o) = v.as_object_mut() {
                o.remove("subscriptionId"); // 自建节点无归属
            }
            v
        })
        .collect();

    // 0 节点即报错（与 Polaris 对齐）：空集会让渲染端「导入成功但什么也没有」，
    // 且不可识别格式本就该由前端门控报错（ipc-channels.ts:31「不可识别格式 throw」）。
    if nodes.is_empty() {
        if let Some(warning) = parsed.unsupported_naive_trust.as_ref() {
            return ApiResponse::err_with_code(
                local_import_warning(lang, warning),
                "IMPORT_NAIVE_TRUST_UNSUPPORTED",
            );
        }
        let mut message = t(lang, key::NATIVE_IMPORT_EMPTY);
        if let Some(warning) = parsed.warnings.first() {
            message.push(' ');
            message.push_str(&local_import_warning(lang, warning));
        }
        return ApiResponse::err(message);
    }

    let mut warnings: Vec<_> = parsed
        .warnings
        .iter()
        .map(|warning| local_import_warning(lang, warning))
        .collect();
    if let Some(count) =
        polaris_config_engine::user_config::tls_pin::cert_pin_import_warning(&parsed.servers)
    {
        warnings
            .push(t(lang, key::NATIVE_IMPORT_CERT_PIN).replace("{{detail}}", &count.to_string()));
    }
    ApiResponse::ok(json!({
        "nodes": nodes,
        // 仅来自 Clash proxy-providers；provider 需联网拉取 → 本地导入路径恒空（对齐「不联网拉取」契约）。
        "subscriptions": [],
        "stats": {
            "imported": nodes.len(),
            // custom 透传：不建模的 sing-box type（`hysteria` v1 / `tor` / 独立 `shadowtls` /
            // `openconnect` / `openvpn-*` …）原文入库、可编辑，使用时由 `kernel:probeOutbound`
            // 按内核实况置灰（内核即权威，不在此复刻协议白名单）。
            "unsupported": unsupported,
            "skipped": parsed.skipped,
            "failed": parsed.failed,
        },
        "warnings": warnings,
        "format": import_format_label(format),
    }))
}

/// net-stack 格式探测 → 前端 `ImportFormat`（`ui/src/shared/types.ts:248`）。
///
/// 前端联合类型是 `'singbox'|'xray'|'clash'|'links'|'unknown'`：base64 与 url-list 在前端
/// 同属 `links`（两者只是编码差异，节点级语义一致）；`xray` 走 xray JSON 导入（C17 已移植）。
fn import_format_label(f: polaris_net_stack::subscription::SubscriptionFormat) -> &'static str {
    use polaris_net_stack::subscription::SubscriptionFormat as F;
    match f {
        F::Clash => "clash",
        F::SingboxJson => "singbox",
        F::XrayJson => "xray",
        F::Base64 | F::UrlList => "links",
        F::Unknown => "unknown",
    }
}

enum LocalImportReadError {
    TooLarge,
    Failed,
}

fn local_import_read_message(error: LocalImportReadError) -> &'static str {
    match error {
        LocalImportReadError::TooLarge => "import.fileTooLarge",
        LocalImportReadError::Failed => "import.fileReadFail",
    }
}

/// Apply the same read deadline and byte cap to picked and dropped documents.
async fn read_local_import_text(
    open: impl std::future::Future<Output = Result<tokio::fs::File, LocalImportReadError>>,
) -> Result<String, LocalImportReadError> {
    let read = async {
        let file = open.await?;
        let metadata = file
            .metadata()
            .await
            .map_err(|_| LocalImportReadError::Failed)?;
        if metadata.len() > LOCAL_IMPORT_MAX_BYTES {
            return Err(LocalImportReadError::TooLarge);
        }
        // The selected file can grow after metadata was read, or report no size.
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        file.take(LOCAL_IMPORT_MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| LocalImportReadError::Failed)?;
        if bytes.len() as u64 > LOCAL_IMPORT_MAX_BYTES {
            return Err(LocalImportReadError::TooLarge);
        }
        String::from_utf8(bytes).map_err(|_| LocalImportReadError::Failed)
    };
    tokio::time::timeout(LOCAL_IMPORT_FILE_READ_TIMEOUT, read)
        .await
        .map_err(|_| LocalImportReadError::Failed)?
}

/// Only the explicit native picker grants a source. Empty cancellation and
/// read failures remain distinct; the caller passes returned text to the parser once.
pub(crate) async fn read_native_local_import(
    lang: Lang,
    #[cfg(target_os = "ios")] attachment: u64,
) -> Result<Option<String>, &'static str> {
    const FAILED: &str = "import.fileReadFail";
    #[cfg(not(desktop))]
    let _ = lang;

    #[cfg(target_os = "ios")]
    let open = {
        use crate::slint_ios::{pick_document, DocumentKind};

        let Some(document) = pick_document(attachment, DocumentKind::Subscription)
            .await
            .map_err(|error| {
                // The staged UIDocumentPicker status 3 denotes the same size cap
                // before Rust opens the selected copy.
                if error == "Selected document exceeds its size limit" {
                    local_import_read_message(LocalImportReadError::TooLarge)
                } else {
                    FAILED
                }
            })?
        else {
            return Ok(None);
        };
        async move {
            tokio::fs::File::open(document.path())
                .await
                .map_err(|_| LocalImportReadError::Failed)
        }
    };

    #[cfg(not(target_os = "ios"))]
    let open = {
        use crate::commands::picked_file::{pick_native_file, with_native_picked_gateway_blocking};

        let Some((target, _)) = pick_native_file(
            None,
            #[cfg(desktop)]
            rfd::FileDialog::new()
                .set_title(t(lang, key::NATIVE_CONFIG_PICK_TITLE))
                .add_filter(
                    t(lang, key::NATIVE_CONFIG_FILE_TYPE),
                    &["json", "yaml", "yml", "txt", "conf"],
                )
                .add_filter(t(lang, key::NATIVE_ALL_FILES), &["*"]),
            (),
        )
        .await
        .map_err(|_| FAILED)?
        else {
            return Ok(None);
        };
        async move {
            match classify(&target) {
                PickedTarget::Path(path) => tokio::fs::File::open(path)
                    .await
                    .map_err(|_| LocalImportReadError::Failed),
                PickedTarget::Uri(uri) => {
                    let file =
                        with_native_picked_gateway_blocking(Some(uri), false, |gateway, target| {
                            target
                                .as_ref()
                                .map(|target| open_picked_for_read(gateway, target))
                        })
                        .await
                        .map_err(|_| LocalImportReadError::Failed)?
                        .ok_or(LocalImportReadError::Failed)?
                        .map_err(|_| LocalImportReadError::Failed)?;
                    Ok(tokio::fs::File::from_std(file))
                }
            }
        }
    };
    read_local_import_text(open)
        .await
        .map(Some)
        .map_err(local_import_read_message)
}

#[cfg(desktop)]
pub(crate) async fn read_dropped_native_local_import(
    path: std::path::PathBuf,
) -> Result<Option<String>, &'static str> {
    read_local_import_text(async {
        let metadata = tokio::fs::metadata(&path)
            .await
            .map_err(|_| LocalImportReadError::Failed)?;
        if !metadata.is_file() {
            return Err(LocalImportReadError::Failed);
        }
        tokio::fs::File::open(path)
            .await
            .map_err(|_| LocalImportReadError::Failed)
    })
    .await
    .map(Some)
    .map_err(local_import_read_message)
}

fn current_iso() -> String {
    // 复用 stats-engine 的 created_at_to_rfc3339（无 chrono/time 依赖）；旧实现把整个 epoch 秒塞进秒字段
    // 产出非法 ISO（前端 Invalid Date），改为真 epoch-millis→RFC3339。时钟异常 → 空串，不 panic。
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .and_then(polaris_stats_engine::created_at_to_rfc3339)
        .unwrap_or_default()
}

fn new_uuid() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("pol-{nanos:032x}")
}

#[cfg(test)]
mod tests;

mod pipeline;
#[cfg(test)]
use pipeline::ProviderProgress;
use pipeline::{fetch_parse_resolve, operation_timeout_error, FetchOutcome};

mod create;
pub(crate) use create::cancel_native_subscription_create;
pub(crate) use create::start_native_subscription_create;
