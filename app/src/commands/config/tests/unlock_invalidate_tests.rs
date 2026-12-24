use super::super::*;
use crate::test_support::TestDir;

fn temp_dir(tag: &str) -> TestDir {
    TestDir::new(&format!("polaris-unlock-inval-{tag}-"))
}

/// 纯谓词：出口 identity 变判准（两侧 Option）。打断（恒 true / 恒 false）→ 对应断言转红。
#[test]
fn selected_exit_changed_only_on_identity_change() {
    assert!(selected_exit_changed(Some("a"), Some("b")), "换节点 → 变");
    assert!(
        !selected_exit_changed(Some("a"), Some("a")),
        "重选同一节点 → 不变（防白刷）"
    );
    assert!(
        selected_exit_changed(None, Some("a")),
        "首次选中（旧 None）→ 变"
    );
    assert!(
        selected_exit_changed(Some("a"), None),
        "清除选中（新 None）→ 变"
    );
    assert!(!selected_exit_changed(None, None), "始终无选中 → 不变");
}

mod native {
    use super::*;
    use crate::runtime::proxy::NativeServiceEvent;
    use crate::runtime::unlock::{UnlockEventSink, UnlockRuntime};
    use polaris_unlock::{UnlockResult, UnlockSnapshot};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Invalidations {
        runtime: UnlockRuntime,
        received: Mutex<Vec<(bool, bool)>>,
    }

    impl UnlockEventSink for Invalidations {
        fn progress(&self, _: &str, _: &UnlockResult) {}
        fn updated(&self, _: &UnlockSnapshot) {}
        fn invalidated(&self, running: bool, exit_blocked: bool) {
            self.received.lock().unwrap().push((running, exit_blocked));
        }
    }

    fn observe(proxy: &ProxyRuntime) -> Arc<Invalidations> {
        proxy
            .install_native_service_observer(|| {
                let invalidations = Arc::new(Invalidations::default());
                let observer = invalidations.clone();
                (invalidations, move |event| {
                    if let NativeServiceEvent::UnlockInvalidation {
                        running,
                        exit_blocked,
                    } = event
                    {
                        observer
                            .runtime
                            .invalidate(&*observer, running, exit_blocked);
                    }
                })
            })
            .unwrap()
    }

    #[test]
    fn invalidate_fires_once_on_exit_change() {
        let dir = temp_dir("change");
        let app = AppRuntime::new(dir.path().to_path_buf()).unwrap();
        let invalidations = observe(app.proxy());
        let epoch = invalidations.runtime.epoch();

        invalidate_unlock_on_exit_change(app.proxy(), Some("a"), Some("b"));

        assert_eq!(*invalidations.received.lock().unwrap(), [(false, false)]);
        assert_eq!(invalidations.runtime.epoch(), epoch + 1);
    }

    #[test]
    fn invalidate_skips_when_exit_unchanged() {
        let dir = temp_dir("unchanged");
        let app = AppRuntime::new(dir.path().to_path_buf()).unwrap();
        let invalidations = observe(app.proxy());
        let epoch = invalidations.runtime.epoch();

        invalidate_unlock_on_exit_change(app.proxy(), Some("a"), Some("a"));

        assert!(invalidations.received.lock().unwrap().is_empty());
        assert_eq!(invalidations.runtime.epoch(), epoch);
    }

    #[cfg(not(target_os = "ios"))]
    #[test]
    fn invalidate_propagates_running_state() {
        let (proxy, _ticket, _dir) = ProxyRuntime::ready_commit_fixture_for_test();
        let invalidations = observe(&proxy);

        invalidate_unlock_on_exit_change(&proxy, Some("a"), Some("b"));

        assert_eq!(*invalidations.received.lock().unwrap(), [(true, false)]);
    }
}

/// Verify the same identity comparison with values read before and after a real config write.
#[test]
fn extraction_chain_detects_change_and_guards_unrelated_write() {
    let dir = temp_dir("extract");
    let mgr = ConfigManager::new(dir.clone());
    // 建含 node-a/node-b 的合法配置（selectedServerId 存在性校验要求节点真在册，否则 save 校验 Err）。
    let mut cfg = mgr.load_full().unwrap();
    cfg.as_object_mut().unwrap().insert(
        "servers".into(),
        json!([
            { "id": "node-a", "name": "A", "protocol": "trojan", "address": "1.2.3.4", "port": 443, "password": "pw" },
            { "id": "node-b", "name": "B", "protocol": "trojan", "address": "5.6.7.8", "port": 443, "password": "pw" },
        ]),
    );
    cfg.as_object_mut()
        .unwrap()
        .insert("selectedServerId".into(), json!("node-a"));
    mgr.save_full(&cfg).unwrap();
    assert_eq!(
        current_selected_server_id(&mgr).as_deref(),
        Some("node-a"),
        "读回刚置的选中出口"
    );

    // 换选中出口：捕获旧 → set_value 新 → 提取新 → 判「变」。
    let old = current_selected_server_id(&mgr);
    let new_cfg = mgr.set_value("selectedServerId", json!("node-b")).unwrap();
    let new_sel = new_cfg.get("selectedServerId").and_then(Value::as_str);
    assert!(
        selected_exit_changed(old.as_deref(), new_sel),
        "换出口 → 失效"
    );

    // 无关键写（改 mixedPort，不动选中）：判「不变」（守卫白刷）。
    let old2 = current_selected_server_id(&mgr);
    let cfg2 = mgr.set_value("mixedPort", json!(7890)).unwrap();
    let new2 = cfg2.get("selectedServerId").and_then(Value::as_str);
    assert!(
        !selected_exit_changed(old2.as_deref(), new2),
        "无关键写不改出口 → 不失效"
    );
}
