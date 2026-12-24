//! Native destination tests with a recording file gateway.
//!
//! URI tests exercise the Rust routing and the bytes written or read. The
//! recording gateway uses real temporary files and checks truncate semantics
//! and bytes received before a partial failure. Local paths bypass it entirely.
//! Android descriptor grants and iOS security-scoped coordination are owned by
//! their platform pickers and require platform verification.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::str::FromStr as _;
use std::sync::Mutex;

use super::{
    classify, display_of, file_name_of, open_picked_for_read, stream_into_picked, write_picked,
    FileAccess, FileGateway, FilePath, PickedTarget,
};
use crate::test_support::TestDir;

/// 记账网关：把 URI 目标映射到一份真实的临时文件，并记下每一次被调用的目标。
///
/// 两件事同时要：**正**侧靠「真的落了字节」证明这条路是通的，**负**侧靠
/// [`RecordingGateway::calls`] 恒为空证明桌面那条路根本没绕到这里来。只记调用不真写，
/// 正侧就只能证明「被调用了」而证明不了「写成了」；只真写不记调用，负侧就没有判据。
pub(crate) struct RecordingGateway {
    /// URI 目标在本机的替身文件。
    backing: PathBuf,
    calls: Mutex<Vec<String>>,
    /// `Some(n)` ⇒ 经 [`FileGateway::open_for_write`] 拿到的写者在接收满 `n` 字节后报错。
    fail_write_after: Option<u64>,
}

impl RecordingGateway {
    pub(crate) fn new(backing: PathBuf) -> Self {
        Self {
            backing,
            calls: Mutex::new(Vec::new()),
            fail_write_after: None,
        }
    }

    /// 同 [`Self::new`]，但流式写入在**第 `n` 字节**失败：前 `n` 字节真的落进替身文件，
    /// 之后每次 `write` 都报错。模拟的是 SAF 上「本地 fd 写到一半失败」—— `taildrop_save`
    /// URI 支唯一拿不回原子性的那一跳。
    pub(crate) fn failing_write_after(backing: PathBuf, n: u64) -> Self {
        Self {
            fail_write_after: Some(n),
            ..Self::new(backing)
        }
    }

    /// 替身文件当前的字节数（不存在 → `None`）。与回执比对用：这是**独立于被测代码**量出来的
    /// 「目标上真实留下了多少」。
    pub(crate) fn backing_len(&self) -> Option<u64> {
        std::fs::metadata(&self.backing).ok().map(|m| m.len())
    }

    /// 至今被打开过的目标（URI 原文，按调用顺序）。
    pub(crate) fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("网关记账锁").clone()
    }

    /// 替身文件当前的内容（不存在 → `None`）。
    pub(crate) fn contents(&self) -> Option<String> {
        std::fs::read_to_string(&self.backing).ok()
    }

    /// 预置替身文件的内容（读侧用）。
    pub(crate) fn seed(&self, body: &str) {
        std::fs::write(&self.backing, body).expect("预置替身文件");
    }
}

impl FileGateway for RecordingGateway {
    fn open(&self, target: &FilePath, access: FileAccess) -> std::io::Result<std::fs::File> {
        self.calls
            .lock()
            .expect("网关记账锁")
            .push(target.to_string());
        match access {
            FileAccess::Read => std::fs::File::open(&self.backing),
            FileAccess::Overwrite => std::fs::File::create(&self.backing),
        }
    }

    fn open_for_write(&self, target: &FilePath) -> std::io::Result<Box<dyn std::io::Write>> {
        let file = self.open(target, FileAccess::Overwrite)?;
        Ok(match self.fail_write_after {
            None => Box::new(file),
            Some(budget) => Box::new(FailAfter { file, budget }),
        })
    }
}

/// 接收满 `budget` 字节后每次 `write` 都报错的写者。最后一次可以**短写**（只收下剩余额度），
/// 于是失败点精确落在第 `budget` 字节上，而不是落在某个 64 KiB 缓冲块的边界上。
struct FailAfter {
    file: std::fs::File,
    budget: u64,
}

impl std::io::Write for FailAfter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.budget == 0 {
            return Err(std::io::Error::other("注入的写失败（RecordingGateway）"));
        }
        let take = buf
            .len()
            .min(usize::try_from(self.budget).unwrap_or(usize::MAX));
        let n = std::io::Write::write(&mut self.file, &buf[..take])?;
        self.budget -= n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        std::io::Write::flush(&mut self.file)
    }
}

/// 一个形状取自真机的 SAF 目标（Downloads provider 的 document URI）。
pub(crate) const SAF_URI: &str = "content://com.android.providers.downloads.documents/document/42";

/// SAF 目标。**断言它真的落在 URL 变体上** —— 不然整条正侧会在一个「其实是路径」的输入上假绿。
pub(crate) fn saf_file_path() -> FilePath {
    let parsed = FilePath::from_str(SAF_URI).expect("FilePath::from_str 是 Infallible");
    assert!(
        matches!(parsed, FilePath::Url(_)),
        "content: URI 必须解析成 Url 变体，否则这条判据测的不是 W-18 那个形态"
    );
    parsed
}

/// 建一个 URI 目标 + 它的记账网关。
pub(crate) fn saf_target(dir: &TestDir, backing_name: &str) -> (FilePath, RecordingGateway) {
    (
        saf_file_path(),
        RecordingGateway::new(dir.path().join(backing_name)),
    )
}

/// A convertible file URL must still take the gateway branch.
pub(crate) fn file_url_of(path: &Path) -> FilePath {
    let url = reqwest::Url::from_file_path(path).expect("convert the fixture path");
    let parsed = FilePath::from_str(url.as_str()).unwrap();
    assert_eq!(parsed.clone().into_path().as_deref(), Ok(path));
    assert_eq!(classify(&parsed), PickedTarget::Uri(parsed.clone()));
    parsed
}

/// 桌面负侧的真实形态：对话框交回的裸路径。
pub(crate) fn desktop_target(path: &Path) -> FilePath {
    let parsed = FilePath::Path(path.to_path_buf());
    assert_eq!(
        classify(&parsed),
        PickedTarget::Path(path.to_path_buf()),
        "桌面形态必须落进路径侧 —— 那条路上 std::fs 一行没变"
    );
    parsed
}

/* ══════════════ ① 分派：形态判定是「哪个变体」，不是「转不转得出路径」 ══════════════ */

#[test]
fn classify_splits_on_the_variant_not_on_whether_a_path_can_be_derived() {
    // 正：content URI 没有文件系统路径。
    assert!(
        matches!(classify(&saf_file_path()), PickedTarget::Uri(_)),
        "content URI 必须落进 URI 侧"
    );

    // 负（**桌面形态**）：裸路径 —— 桌面的对话框只产得出这一种，故这才是「桌面一行不变」的
    // 可执行判据。
    let dir = TestDir::new("polaris-picked-classify");
    let local = dir.path().join("export.md");
    let _ = desktop_target(&local);

    // Even an ordinary file URL leaves access to the platform gateway.
    let as_url = file_url_of(&local);
    assert!(
        as_url.clone().into_path().is_ok(),
        "本条的前提：这个 URL 转得出路径（转不出就测不到「转得出也仍走 URI 侧」）"
    );
    assert!(matches!(classify(&as_url), PickedTarget::Uri(_)));
}

#[test]
fn display_of_keeps_the_desktop_string_and_hands_back_every_url_verbatim() {
    let dir = TestDir::new("polaris-picked-display");
    let local = dir.path().join("a.md");

    // 负（桌面）：回执逐字不变 —— 改动前就是 `path.to_string_lossy()`。
    assert_eq!(
        display_of(&desktop_target(&local)),
        local.to_string_lossy().into_owned()
    );

    // URL 侧一律回原文，且回执必须**解析回同一支**：那个字符串会经前端绕一圈再
    // `FilePath::from_str` 回来（`backup_import_apply`）。若这里把 `file:` URL 降解成路径，
    // 往返回来的就是 `Path` 变体 —— iOS 上等于中途掉出 security scope 那一支。
    for url in [saf_file_path(), file_url_of(&local)] {
        let echoed = display_of(&url);
        assert_eq!(echoed, url.to_string(), "URL 侧回执必须是原文");
        let round_tripped = FilePath::from_str(&echoed).expect("FilePath::from_str 是 Infallible");
        assert_eq!(
            classify(&round_tripped),
            classify(&url),
            "display_of → 前端 → from_str 这条往返必须落回同一支"
        );
    }
    assert_eq!(display_of(&saf_file_path()), SAF_URI);
}

#[test]
fn file_name_of_takes_the_last_uri_segment_and_never_pretends_to_be_a_path() {
    let dir = TestDir::new("polaris-picked-name");
    assert_eq!(
        file_name_of(&FilePath::Path(dir.path().join("sub.yaml"))),
        "sub.yaml"
    );
    assert_eq!(file_name_of(&saf_file_path()), "42");
}

/* ══════════════ ② 写：正负两侧 ══════════════ */

#[test]
fn writing_to_a_content_uri_goes_through_the_gateway_and_really_lands_bytes() {
    let dir = TestDir::new("polaris-picked-write-uri");
    let (target, gateway) = saf_target(&dir, "saf-doc");

    write_picked(&gateway, &target, b"exported-body").expect("URI 目标必须写得出去");

    assert_eq!(
        gateway.calls(),
        vec![SAF_URI.to_string()],
        "URI 目标必须交给文件网关，不许自己去拼路径"
    );
    assert_eq!(
        gateway.contents().as_deref(),
        Some("exported-body"),
        "「不报错」不等于「写进去了」—— 这一条断言的是字节"
    );
}

#[test]
fn writing_to_a_content_uri_truncates_whatever_was_already_there() {
    // Use a longer existing document so an untruncated suffix fails the check.
    let dir = TestDir::new("polaris-picked-write-truncate");
    let (target, gateway) = saf_target(&dir, "saf-doc");
    gateway.seed("OLD-BACKUP-CONTENT-THAT-IS-MUCH-LONGER-THAN-THE-NEW-BODY");

    write_picked(&gateway, &target, b"{\"v\":\"1.1\"}").expect("URI 目标必须写得出去");

    assert_eq!(
        gateway.contents().as_deref(),
        Some("{\"v\":\"1.1\"}"),
        "必须**逐字相等**，不能用 contains —— 带着旧尾巴同样会让 contains 通过"
    );
}

#[test]
fn writing_to_a_file_url_also_goes_through_the_gateway() {
    // Assert the Rust dispatch only. UIKit stages security-scoped files separately.
    let dir = TestDir::new("polaris-picked-write-file-url");
    let (_, gateway) = saf_target(&dir, "ios-doc");
    let picked = dir.path().join("picked.md");
    let target = file_url_of(&picked);

    write_picked(&gateway, &target, b"ios-body").expect("file: URL 目标必须写得出去");

    assert_eq!(
        gateway.calls(),
        vec![target.to_string()],
        "file: URL 必须经网关 —— 直接 std::fs 开它在 iOS 上没有 security scope"
    );
    assert_eq!(gateway.contents().as_deref(), Some("ios-body"));
    assert!(
        !picked.exists(),
        "字节必须落在网关那一侧；直接落到路径上说明分派又绕回了 std::fs"
    );
}

#[test]
fn writing_to_a_local_path_never_touches_the_gateway() {
    // 桌面负侧：只喂**裸路径**（桌面的对话框只产得出这一种）。
    let dir = TestDir::new("polaris-picked-write-path");
    let out = dir.path().join("export.md");
    // 网关的替身指向另一个文件：一旦有人把桌面这条路也改道过去，下面两条断言会同时红。
    let gateway = RecordingGateway::new(dir.path().join("must-stay-untouched"));

    write_picked(&gateway, &desktop_target(&out), b"desktop-body").expect("桌面目标必须写得出去");
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "desktop-body");

    assert!(
        gateway.calls().is_empty(),
        "桌面必须仍走 std::fs 原路，一次都不该碰文件网关"
    );
    assert!(
        gateway.contents().is_none(),
        "桌面那条路不许在网关的替身上留下任何痕迹"
    );
}

/* ══════════════ ②-b 流式写（`stream_into_picked`）：正负两侧 + 一条截断 ══════════════ */

#[test]
fn streaming_into_a_content_uri_goes_through_the_gateway_and_really_lands_bytes() {
    let dir = TestDir::new("polaris-picked-stream-uri");
    let (target, gateway) = saf_target(&dir, "saf-doc");
    let source = dir.path().join("staged.bin");
    std::fs::write(&source, b"taildrop-payload").expect("预置源文件");

    let mut reader = std::fs::File::open(&source).expect("打开源文件");
    let n = stream_into_picked(&gateway, &target, &mut reader).expect("URI 目标必须写得出去");

    assert_eq!(
        n,
        b"taildrop-payload".len() as u64,
        "返回的必须是真写出的字节数"
    );
    assert_eq!(
        gateway.calls(),
        vec![SAF_URI.to_string()],
        "URI 目标必须交给文件网关，不许自己去拼路径"
    );
    assert_eq!(
        gateway.contents().as_deref(),
        Some("taildrop-payload"),
        "「不报错」不等于「写进去了」—— 这一条断言的是字节"
    );
}

#[test]
fn streaming_into_a_content_uri_truncates_whatever_was_already_there() {
    // A provider may return an existing document when the user chooses to replace it.
    let dir = TestDir::new("polaris-picked-stream-trunc");
    let (target, gateway) = saf_target(&dir, "saf-doc");
    gateway.seed("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
    let source = dir.path().join("staged.bin");
    std::fs::write(&source, b"short").expect("预置源文件");

    let mut reader = std::fs::File::open(&source).expect("打开源文件");
    stream_into_picked(&gateway, &target, &mut reader).expect("URI 目标必须写得出去");

    assert_eq!(
        gateway.contents().as_deref(),
        Some("short"),
        "新内容必须完整替换旧文档 —— 留下旧尾巴的取件文件会静默损坏"
    );
}

#[test]
fn streaming_into_a_local_path_never_touches_the_gateway() {
    // 桌面负侧：`taildrop_save` 的路径支根本不走这个函数（它走 `.part` + rename），
    // 但本函数的路径臂仍必须是 `std::fs` 原路 —— 哪天有人把桌面改道过来，这两条会同时红。
    let dir = TestDir::new("polaris-picked-stream-path");
    let out = dir.path().join("saved.bin");
    let gateway = RecordingGateway::new(dir.path().join("must-stay-untouched"));
    let source = dir.path().join("staged.bin");
    std::fs::write(&source, b"desktop-payload").expect("预置源文件");

    let mut reader = std::fs::File::open(&source).expect("打开源文件");
    stream_into_picked(&gateway, &desktop_target(&out), &mut reader).expect("桌面目标必须写得出去");

    assert_eq!(std::fs::read(&out).unwrap(), b"desktop-payload");
    assert!(
        gateway.calls().is_empty(),
        "桌面必须仍走 std::fs 原路，一次都不该碰文件网关"
    );
    assert!(
        gateway.contents().is_none(),
        "桌面那条路不许在网关的替身上留下任何痕迹"
    );
}

/* ══════════════ ③ 读：正负两侧 ══════════════ */

fn read_picked_to_string(gateway: &dyn FileGateway, target: &FilePath) -> std::io::Result<String> {
    let mut body = String::new();
    open_picked_for_read(gateway, target)?.read_to_string(&mut body)?;
    Ok(body)
}

#[test]
fn reading_a_content_uri_goes_through_the_gateway_and_really_returns_bytes() {
    let dir = TestDir::new("polaris-picked-read-uri");
    let (target, gateway) = saf_target(&dir, "saf-doc");
    gateway.seed("{\"version\":\"1.1\"}");

    let body = read_picked_to_string(&gateway, &target).expect("URI 目标必须读得出来");

    assert_eq!(body, "{\"version\":\"1.1\"}");
    assert_eq!(gateway.calls(), vec![SAF_URI.to_string()]);
}

#[test]
fn reading_a_file_url_also_goes_through_the_gateway() {
    let dir = TestDir::new("polaris-picked-read-file-url");
    let (_, gateway) = saf_target(&dir, "ios-doc");
    gateway.seed("ios-source");
    let target = file_url_of(&dir.path().join("picked.polaris-backup"));

    assert_eq!(
        read_picked_to_string(&gateway, &target).expect("file: URL 目标必须读得出来"),
        "ios-source"
    );
    assert_eq!(gateway.calls(), vec![target.to_string()]);
}

#[test]
fn reading_a_local_path_never_touches_the_gateway() {
    let dir = TestDir::new("polaris-picked-read-path");
    let src = dir.path().join("backup.polaris-backup");
    std::fs::write(&src, "{\"version\":\"1.0\"}").unwrap();
    let gateway = RecordingGateway::new(dir.path().join("must-stay-untouched"));

    assert_eq!(
        read_picked_to_string(&gateway, &desktop_target(&src)).unwrap(),
        "{\"version\":\"1.0\"}"
    );
    assert!(gateway.calls().is_empty(), "桌面读侧必须仍走 std::fs 原路");
}

#[test]
fn streaming_handle_follows_the_same_split() {
    let dir = TestDir::new("polaris-picked-stream");
    let (uri_target, gateway) = saf_target(&dir, "saf-doc");
    gateway.seed("stream-me");

    let mut buf = String::new();
    open_picked_for_read(&gateway, &uri_target)
        .expect("URI 目标必须开得出只读句柄")
        .read_to_string(&mut buf)
        .unwrap();
    assert_eq!(buf, "stream-me");
    assert_eq!(gateway.calls(), vec![SAF_URI.to_string()]);

    let local = dir.path().join("local.conf");
    std::fs::write(&local, "local-body").unwrap();
    let mut buf = String::new();
    open_picked_for_read(&gateway, &desktop_target(&local))
        .expect("桌面目标必须开得出只读句柄")
        .read_to_string(&mut buf)
        .unwrap();
    assert_eq!(buf, "local-body");
    assert_eq!(
        gateway.calls().len(),
        1,
        "桌面那次不许再进网关（计数仍是 URI 那一次）"
    );
}

/* ══════════════ ④ 正向对照：这套判据报得出错 ══════════════ */

#[test]
fn a_gateway_failure_is_reported_and_not_swallowed() {
    // 替身落在一个**不存在的目录**里 ⇒ 打开必失败。上面几条全是成功路径，这里喂一个已知应失败
    // 的输入，证明这套判据分得清「成功」与「失败」，而不是对任何输入都点头。
    let dir = TestDir::new("polaris-picked-negative");
    let gateway = RecordingGateway::new(dir.path().join("no-such-dir").join("doc"));

    let err =
        write_picked(&gateway, &saf_file_path(), b"x").expect_err("打不开就必须报错，不许静默成功");
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    assert_eq!(gateway.calls(), vec![SAF_URI.to_string()]);
}

/* ══════════════ ⑥ 流式写中途失败：报的是目标**接收的**字节数 ══════════════ */

#[test]
fn a_stream_that_fails_midway_reports_what_the_target_really_received() {
    let dir = TestDir::new("polaris-picked-stream-fail");
    let gateway = RecordingGateway::failing_write_after(dir.path().join("saf-doc"), 70_000);
    let payload = vec![7u8; 200_000];

    let err = stream_into_picked(&gateway, &saf_file_path(), &mut payload.as_slice())
        .expect_err("注入失败必须报错，不许静默成功");

    assert_eq!(gateway.backing_len(), Some(70_000), "注入点没打上");
    assert_eq!(err.written, 70_000, "written 必须是目标真实接收的字节数");
    assert_eq!(gateway.calls(), vec![SAF_URI.to_string()]);
}
