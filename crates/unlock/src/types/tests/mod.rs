use super::*;

#[test]
fn status_serializes_kebab() {
    let json = serde_json::to_string(&UnlockStatus::Blocked).unwrap();
    assert_eq!(json, "\"blocked\"");
    let back: UnlockStatus = serde_json::from_str("\"partial\"").unwrap();
    assert_eq!(back, UnlockStatus::Partial);
}

/// `Restricted` 变体序列化契约：必须是 `"restricted"`（前端联合类型同字面量）。
/// 打断 rename_all 或改字面量 → 前端 `status === 'restricted'` 分支收不到 → 转红。
#[test]
fn restricted_serializes_lowercase() {
    let json = serde_json::to_string(&UnlockStatus::Restricted).unwrap();
    assert_eq!(json, "\"restricted\"");
    let back: UnlockStatus = serde_json::from_str("\"restricted\"").unwrap();
    assert_eq!(back, UnlockStatus::Restricted);
}

/// 固定上线服务的探测顺序及范围。
#[test]
fn enabled_service_ids_keep_the_probe_order() {
    let got: Vec<&str> = ServiceId::ALL.iter().map(|s| s.as_str()).collect();
    assert_eq!(
        got,
        vec!["chatgpt", "claude", "gemini", "netflix", "disney", "tiktok", "spotify"]
    );
}

/// 已实现的服务恰好出现在上线或待标定集合之一。
///
/// 守的是「服务被**静默**弄丢」：某个 id 既不在 `ALL` 也不在 `PENDING_CALIBRATION`，
/// 就成了有 checker 有单测、却谁也不知道它没上线的孤儿。
#[test]
fn enabled_and_pending_cover_implemented_service_ids() {
    const IMPLEMENTED: &[&str] = &[
        "chatgpt", "claude", "gemini", "grok", "netflix", "disney", "tiktok", "spotify",
    ];
    for pending in ServiceId::PENDING_CALIBRATION {
        assert!(
            !ServiceId::ALL.contains(pending),
            "{} 同时在上线集与停飞集 —— 开关自相矛盾",
            pending.as_str()
        );
    }
    let mut got: Vec<&str> = ServiceId::ALL
        .iter()
        .chain(ServiceId::PENDING_CALIBRATION)
        .map(|s| s.as_str())
        .collect();
    got.sort_unstable();
    let mut want = IMPLEMENTED.to_vec();
    want.sort_unstable();
    assert_eq!(got, want, "上线集和待标定集应覆盖全部已实现服务");
}

/// `Grok`/`Tiktok` 字面量契约：前端是 `'grok'` / `'tiktok'`（非 `'xai'` / `'tikTok'`）——
/// `rename_all = "lowercase"` 保证对齐。打断任一 → 前端 `unlock.results['tiktok']` 恒 undefined
/// → 徽章恒 idle（静默不显，比报错隐蔽）。grok 当前停飞（[`ServiceId::PENDING_CALIBRATION`]），
/// 这条替它把字面量锁住，标定后翻开关即用，不必再对一遍序列化名。
#[test]
fn grok_and_tiktok_serialize_lowercase() {
    assert_eq!(serde_json::to_string(&ServiceId::Grok).unwrap(), "\"grok\"");
    assert_eq!(ServiceId::Grok.as_str(), "grok");
    assert_eq!(
        serde_json::to_string(&ServiceId::Tiktok).unwrap(),
        "\"tiktok\""
    );
    assert_eq!(ServiceId::Tiktok.as_str(), "tiktok");
}

#[test]
fn result_skip_none_region() {
    let json = serde_json::to_string(&UnlockResult::timeout()).unwrap();
    assert_eq!(json, "{\"status\":\"timeout\"}");
}

/// 快照保留既有的 camelCase JSON 字段。
#[test]
fn snapshot_serializes_camel_case() {
    let mut snap = UnlockSnapshot::all_timeout();
    snap.checked_at = Some(42);
    snap.low_confidence = Some(true);
    let v: serde_json::Value = serde_json::to_value(&snap).unwrap();
    assert!(
        v.get("checkedAt").is_some(),
        "前端读 checkedAt（非 checked_at）"
    );
    assert!(v.get("checked_at").is_none(), "不得发 snake_case 键");
    assert!(v.get("lowConfidence").is_some(), "前端读 lowConfidence");

    let mut blocked = UnlockSnapshot::blocked(UnlockBlockedReason::ProxyNotRunning);
    blocked.not_ready = Some(true);
    let bv: serde_json::Value = serde_json::to_value(&blocked).unwrap();
    assert_eq!(
        bv.get("blockedReason").and_then(|x| x.as_str()),
        Some("proxy-not-running")
    );
    assert!(bv.get("notReady").is_some(), "快照使用 notReady");
}

#[test]
fn snapshot_all_timeout_covers_every_service() {
    let s = UnlockSnapshot::all_timeout();
    assert_eq!(s.results.len(), ServiceId::ALL.len());
    for v in s.results.values() {
        assert_eq!(v.status, UnlockStatus::Timeout);
    }
    assert!(s.checked_at.is_none());
}
