use super::*;

#[test]
fn conn_limiter_caps_in_flight_connections() {
    let limiter = ConnLimiter::new();
    // 4 个已授权 uid 各取满单 uid 上限 = 正好用满全局上限。
    let uids = (0..).take(MAX_CONCURRENT_CONNECTIONS / MAX_CONNECTIONS_PER_UID);
    let mut held: Vec<_> = uids
        .flat_map(|uid| (0..MAX_CONNECTIONS_PER_UID).map(move |_| uid))
        .map(|uid| limiter.try_acquire(Some(uid)).expect("上限内应发许可"))
        .collect();
    assert_eq!(limiter.live(), MAX_CONCURRENT_CONNECTIONS);
    // 达上限 → 快速失败（不排队、不阻塞），新来的 uid 也一样。
    assert!(
        limiter.try_acquire(Some(1000)).is_none(),
        "超上限仍发许可 ⇒ 闸门形同虚设"
    );
    // 归还一个 → 立即又能收（正向对照：不是「一关就永久关死」）。
    held.pop();
    let again = limiter.try_acquire(Some(1000)).expect("归还后应能再取");
    drop((held, again));
    assert_eq!(limiter.live(), 0, "全部归还后应归零");
}

/// 单个 uid 用满自己的份额后，其他已授权 uid 仍能拿到许可；它自己归还一个后又能取。
#[test]
fn one_uid_cannot_take_every_permit() {
    let limiter = ConnLimiter::new();
    let mut hog: Vec<_> = (0..MAX_CONNECTIONS_PER_UID)
        .map(|_| limiter.try_acquire(Some(1000)).expect("份额内应发许可"))
        .collect();
    assert!(
        limiter.try_acquire(Some(1000)).is_none(),
        "单 uid 超份额仍发许可 ⇒ 一个 uid 能占满全部许可"
    );
    let other = limiter
        .try_acquire(Some(1001))
        .expect("其他已授权 uid 应仍能连上");
    hog.pop();
    assert!(limiter.try_acquire(Some(1000)).is_some(), "归还后应能再取");
    drop((hog, other));
    assert_eq!(limiter.live(), 0);
}

/// 未授权连接只占自己那本小账：用满后当场被拒，已授权 uid 的许可一个不少。
#[test]
fn unauthorized_peers_do_not_take_authorized_permits() {
    let limiter = ConnLimiter::new();
    let probes: Vec<_> = (0..MAX_UNAUTHORIZED_CONNECTIONS)
        .map(|_| limiter.try_acquire(None).expect("未授权份额内应发许可"))
        .collect();
    assert!(
        limiter.try_acquire(None).is_none(),
        "未授权份额满后必须拒绝"
    );
    let authorized: Vec<_> = (0..)
        .take(MAX_CONCURRENT_CONNECTIONS / MAX_CONNECTIONS_PER_UID)
        .flat_map(|uid| (0..MAX_CONNECTIONS_PER_UID).map(move |_| uid))
        .map(|uid| {
            limiter
                .try_acquire(Some(uid))
                .expect("已授权许可不应被未授权连接占用")
        })
        .collect();
    assert_eq!(
        limiter.live(),
        MAX_CONCURRENT_CONNECTIONS + MAX_UNAUTHORIZED_CONNECTIONS
    );
    drop((probes, authorized));
    assert_eq!(limiter.live(), 0);
}

/// 许可必须随执行体结束归还 —— 包括 panic 展开那条腿（手工加减会漏，漏几次闸门永久关死）。
#[test]
fn conn_permit_is_returned_when_the_connection_thread_panics() {
    let limiter = ConnLimiter::new();
    let permit = limiter.try_acquire(Some(1000)).expect("许可");
    let handle = std::thread::spawn(move || {
        let _permit = permit;
        panic!("模拟连接线程 panic");
    });
    assert!(handle.join().is_err(), "该线程应确实 panic 了");
    assert_eq!(limiter.live(), 0, "panic 展开必须归还许可");
    assert!(
        limiter.try_acquire(Some(1000)).is_some(),
        "闸门不应被 panic 关死"
    );
}

/// 上限是保守值而非「等于没有」：既要挡住耗尽，又不能误伤单 app 的正常并发。
#[test]
fn max_concurrent_connections_is_a_conservative_bound() {
    assert_eq!(MAX_CONCURRENT_CONNECTIONS, 32);
    // 区间断言在编译期即可判定（clippy::assertions_on_constants）→ 放进 const block。
    const {
        assert!(
            MAX_CONCURRENT_CONNECTIONS >= 8,
            "低于正常并发会误伤合法客户端"
        )
    };
    const {
        assert!(
            MAX_CONCURRENT_CONNECTIONS <= 128,
            "上限太高 = 线程/fd 仍可被耗尽，闸门无意义"
        )
    };
}

/// 身份戳不变 ⇒ 命中缓存、不再判定；文件一变（含新建）⇒ 失效、重新判定。
#[cfg(unix)]
#[test]
fn auth_cache_hits_until_the_file_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("authorized-uids");
    let cache = AuthCache::default();
    let calls = std::cell::Cell::new(0);
    let check = |answer: bool| {
        cache.authorized(1000, file_stamp(&path), || {
            calls.set(calls.get() + 1);
            answer
        })
    };

    // 文件不存在也是一种身份（None），同样缓存。
    assert!(!check(false));
    assert!(!check(true), "身份戳未变却重新判定 ⇒ 缓存没命中");
    assert_eq!(calls.get(), 1);

    std::fs::write(&path, "1000\n").unwrap();
    assert!(check(true), "文件出现后必须重新判定");
    assert!(check(false), "文件未再变化应命中缓存");
    assert_eq!(calls.get(), 2);

    std::fs::write(&path, "1000\n1001\n").unwrap();
    assert!(!check(false), "文件内容变化后必须重新判定");
    assert_eq!(calls.get(), 3);
}

/// 缓存有上限：不同 uid 再多，表也不会超过 [`MAX_CACHED_UIDS`]，满了清空后照常判定。
#[test]
fn auth_cache_is_bounded() {
    let cache = AuthCache::default();
    let uids = u32::try_from(MAX_CACHED_UIDS).unwrap() * 3;
    for uid in 0..uids {
        assert!(cache.authorized(uid, None, || true));
        let len = cache.entries.lock().unwrap().len();
        assert!(len <= MAX_CACHED_UIDS, "缓存长到 {len} 项");
    }
    // 早先的 uid 已被清掉 ⇒ 重新判定（拿到新结论），而不是返回旧结论。
    assert!(!cache.authorized(0, None, || false));
}
