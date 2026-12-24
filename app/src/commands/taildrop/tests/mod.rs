use super::selected_file_label;
use std::path::Path;

#[tokio::test]
async fn download_stages_only_a_complete_file_and_leaves_previous_contents_on_failure() {
    use super::stage_download;
    use polaris_singbox_grpc::daemon::DownloadTaildropFileChunk;

    let directory = tempfile::tempdir().unwrap();
    let destination = directory.path().join("report.txt");
    std::fs::write(&destination, b"previous contents").unwrap();
    let chunk = |size, data: &[u8]| DownloadTaildropFileChunk {
        size,
        data: data.to_vec(),
    };
    for input in [
        vec![chunk(8, b""), chunk(0, b"hello")],
        vec![chunk(5, b""), chunk(0, b"hellooo")],
        vec![chunk(5, b""), chunk(0, b"hel")],
        vec![chunk(3, b""), chunk(0, b"abc")],
    ] {
        assert!(stage_download(
            &destination,
            5,
            futures::stream::iter(input.into_iter().map(Ok))
        )
        .await
        .is_err());
        assert_eq!(std::fs::read(&destination).unwrap(), b"previous contents");
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }
    let interrupted = [
        Ok(chunk(5, b"")),
        Ok(chunk(0, b"hel")),
        Err(std::io::Error::other("interrupted transfer")),
    ];
    assert!(
        stage_download(&destination, 5, futures::stream::iter(interrupted))
            .await
            .is_err()
    );
    assert_eq!(std::fs::read(&destination).unwrap(), b"previous contents");
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);

    let input = [chunk(5, b""), chunk(0, b"hel"), chunk(0, b"lo")];
    let staged = stage_download(
        &destination,
        5,
        futures::stream::iter(input.clone().into_iter().map(Ok)),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&destination).unwrap(), b"previous contents");
    drop(staged);
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);

    let staged = stage_download(
        &destination,
        5,
        futures::stream::iter(input.into_iter().map(Ok)),
    )
    .await
    .unwrap();
    staged.publish(&destination).unwrap();
    assert_eq!(std::fs::read(&destination).unwrap(), b"hello");

    let empty = directory.path().join("empty.txt");
    let staged = stage_download(&empty, 0, futures::stream::iter([Ok(chunk(0, b""))]))
        .await
        .unwrap();
    staged.publish(&empty).unwrap();
    assert!(std::fs::read(&empty).unwrap().is_empty());
}

#[test]
fn taildrop_diagnostics_do_not_include_parent_directories() {
    assert_eq!(
        selected_file_label(Path::new("/Users/alice/private/report.txt")),
        "report.txt"
    );
    assert_eq!(selected_file_label(Path::new("/")), "<selected-file>");
}

// An Android SAF document cannot be atomically replaced. Inject a mid-write
// failure into the production copy and verify the real byte count in its error.
use super::{commit_staged_into_picked, open_document_for_send, open_selected_files, ERR_WRITE};
use crate::commands::picked_file::tests::{saf_file_path, RecordingGateway, SAF_URI};
use crate::commands::picked_file::{file_name_of, FilePath};
use crate::test_support::TestDir;
use std::str::FromStr as _;

/// 跨过 64 KiB 拷贝缓冲的边界，失败点才可能落在块中间。
fn staged_payload(dir: &TestDir) -> (std::path::PathBuf, Vec<u8>) {
    let payload: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    let staged = dir.path().join("taildrop-save-0.part");
    std::fs::write(&staged, &payload).expect("预置临时文件");
    (staged, payload)
}

#[test]
fn a_commit_that_fails_midway_reports_the_bytes_that_really_reached_the_document() {
    // 0：一个字节都没进；5：首块中间；65_543：跨过首个 64 KiB 块；199_999：只差最后一个字节。
    for fail_at in [0u64, 5, 65_536 + 7, 199_999] {
        let dir = TestDir::new("polaris-taildrop-commit-fail");
        let (staged, payload) = staged_payload(&dir);
        let total = payload.len() as u64;
        let gateway = RecordingGateway::failing_write_after(dir.path().join("saf-doc"), fail_at);

        let resp =
            commit_staged_into_picked(&gateway, &saf_file_path(), &staged, total, "report.pdf");

        // 前提：注入真的打上了 —— 目标上独立量出来的长度恰是注入点，且短于应灌总量。
        let landed = gateway.backing_len().expect("替身文件必须已被打开并截断过");
        assert_eq!(landed, fail_at, "注入点没打上，本条测的不是半截写");
        assert!(landed < total);

        // ② 错误向上可见，不被吃成成功。
        assert!(!resp.success, "fail_at={fail_at}：半截写不许报成功");
        assert!(resp.data.is_none(), "失败时不许带一份成功回执");
        assert_eq!(resp.code.as_deref(), Some(ERR_WRITE));

        // ① 报的字节数 == 目标上真实留下的字节数（而不是下载下来的 total）。
        let error = resp.error.expect("失败必须带诊断");
        assert!(
            error.contains(&format!("wrote {landed} of {total} staged bytes")),
            "fail_at={fail_at}：诊断必须报目标上真实留下的 {landed} 字节，实得：{error}"
        );

        // ③ 本地临时源按既有约定：失败路径也删。
        assert!(!staged.exists(), "失败路径上临时文件必须删掉");
        assert_eq!(gateway.calls(), vec![SAF_URI.to_string()]);
    }
}

#[test]
fn a_commit_that_succeeds_reports_the_bytes_that_reached_the_document() {
    // 正向对照：同一个函数在不注入失败时报成功，且回执字节数 == 目标长度 == 内容逐字相等。
    let dir = TestDir::new("polaris-taildrop-commit-ok");
    let (staged, payload) = staged_payload(&dir);
    let gateway = RecordingGateway::new(dir.path().join("saf-doc"));

    // 回执来源探针：生产上 `staged_bytes` 与临时文件长度相等，于是「报下载字节数」与「报灌入
    // 字节数」在成功路径上同值、测不出来。这里故意把 `staged_bytes` 报多一截，两个来源才分得开。
    let claimed = payload.len() as u64 + 1000;
    let resp =
        commit_staged_into_picked(&gateway, &saf_file_path(), &staged, claimed, "report.pdf");

    assert!(resp.success, "未注入失败时必须成功：{:?}", resp.error);
    let data = resp.data.expect("成功回执");
    assert_eq!(Some(data), gateway.backing_len());
    assert_eq!(data, payload.len() as u64);
    assert_eq!(
        std::fs::read(dir.path().join("saf-doc")).unwrap(),
        payload,
        "字节必须逐字落进目标"
    );
    assert!(!staged.exists(), "成功路径上临时文件同样要删");
}

/* ══════════════ 发件 URI 支：对端收到的名字从哪来 ══════════════
 *
 * 名字只许来自 `file_name_of`（取 URI 路径段里最后一个**非空**段、不解码），空串落 `taildrop-file`。
 * 用例刻意挑「朴素取 URI 原文末节」会给出不同答案的形态（带 query、尾斜杠），好让名字来源被换掉时变红。
 *
 * 射程：真机 SAF 交回的 URI 末节长什么样（document id 还是文件名）取决于 provider，归真机；
 * 本组钉住的是「本仓这一侧拿哪个值当名字」。
 */

fn seeded_gateway(dir: &TestDir) -> RecordingGateway {
    let gateway = RecordingGateway::new(dir.path().join("picked-doc"));
    gateway.seed("abc");
    gateway
}

#[test]
fn the_name_sent_to_the_peer_comes_from_file_name_of() {
    let cases = [
        (
            "content://com.android.providers.downloads.documents/document/report.pdf",
            "report.pdf",
        ),
        // 退化形态：百分号编码的 document id 原样发出去（不解码，见 `file_name_of` 文档）。
        (
            "content://com.android.externalstorage.documents/document/primary%3ADownload%2Freport.pdf",
            "primary%3ADownload%2Freport.pdf",
        ),
        // query 不是名字的一部分 —— 朴素取原文末节会得到 `report.pdf?token=1`。
        (
            "content://com.example.provider/document/report.pdf?token=1",
            "report.pdf",
        ),
        // 尾斜杠：朴素取原文末节得空串（进而落占位），`file_name_of` 跳过空段。
        ("content://com.example.provider/tree/photos/", "photos"),
    ];
    for (raw, expected) in cases {
        let dir = TestDir::new("polaris-taildrop-send-name");
        let gateway = seeded_gateway(&dir);
        let uri = FilePath::from_str(raw).expect("FilePath::from_str 是 Infallible");
        assert!(matches!(uri, FilePath::Url(_)), "{raw} 必须落在 Url 变体上");

        let selected = open_document_for_send(&gateway, &uri, None)
            .unwrap_or_else(|(msg, code)| panic!("{raw} 必须开得出来：[{code}] {msg}"));

        assert_eq!(selected.name, expected, "{raw}：对端收到的名字");
        assert_eq!(
            selected.name,
            file_name_of(&uri),
            "名字必须就是 file_name_of 的值"
        );
        assert_eq!(selected.size, 3, "声明长度必须是目标真实长度");
        assert_eq!(gateway.calls(), vec![uri.to_string()], "必须经网关打开");
    }
}

#[test]
fn an_empty_file_name_of_falls_back_to_the_placeholder() {
    let dir = TestDir::new("polaris-taildrop-send-placeholder");
    let gateway = seeded_gateway(&dir);
    let uri = FilePath::from_str("content://com.example.provider/").expect("Infallible");
    assert_eq!(
        file_name_of(&uri),
        "",
        "本条的前提：file_name_of 取不到名字"
    );

    let selected = open_document_for_send(&gateway, &uri, None).expect("开得出来");
    assert_eq!(
        selected.name, "taildrop-file",
        "空名字必须落占位，不许发一个无名文件"
    );
}

#[tokio::test]
async fn a_local_path_sends_its_real_basename() {
    // 路径支（桌面，逐字未改）：名字取真 basename，与 `file_name_of` 的路径臂同值。
    let dir = TestDir::new("polaris-taildrop-send-path");
    let path = dir.path().join("report.txt");
    std::fs::write(&path, "abc").unwrap();

    let selected = open_selected_files(vec![path.clone()])
        .await
        .unwrap_or_else(|(msg, code)| panic!("[{code}] {msg}"));

    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0].name, "report.txt");
    assert_eq!(selected[0].name, file_name_of(&FilePath::Path(path)));
    assert_eq!(selected[0].size, 3);
}

#[test]
fn concurrent_staging_owns_unique_files_and_never_touches_a_part_neighbor() {
    use super::TaildropStagedFile;
    use std::io::Write as _;
    let dir = TestDir::new("polaris-taildrop-exclusive-");
    let destination = dir.path().join("report.txt");
    let neighbor = dir.path().join("report.txt.part");
    std::fs::write(&neighbor, b"unrelated document").unwrap();
    let mut first = TaildropStagedFile::create(&destination).unwrap();
    let mut second = TaildropStagedFile::create(&destination).unwrap();
    assert_ne!(first.path, second.path);
    first.file.as_mut().unwrap().write_all(b"first").unwrap();
    first.publish(&destination).unwrap();
    second.file.as_mut().unwrap().write_all(b"second").unwrap();
    assert_eq!(std::fs::read(&destination).unwrap(), b"first");
    let abandoned = second.path.clone();
    drop(second);
    assert!(!abandoned.exists());
    assert_eq!(std::fs::read(&neighbor).unwrap(), b"unrelated document");
    assert_eq!(std::fs::read(&destination).unwrap(), b"first");
}

#[test]
fn failed_rename_and_dropped_unfinished_transfer_clean_only_owned_staging() {
    use super::TaildropStagedFile;
    let dir = TestDir::new("polaris-taildrop-rename-failure-");
    let destination = dir.path().join("nonempty-directory");
    std::fs::create_dir(&destination).unwrap();
    let keep = destination.join("keep");
    std::fs::write(&keep, b"keep").unwrap();
    let staged = TaildropStagedFile::create(&destination).unwrap();
    let path = staged.path.clone();
    assert!(staged.publish(&destination).is_err());
    assert!(!path.exists());
    assert_eq!(std::fs::read(&keep).unwrap(), b"keep");
    let staged = TaildropStagedFile::create(&dir.path().join("unfinished")).unwrap();
    let path = staged.path.clone();
    // Dropping a transfer future drops the same owner, including read/write error paths.
    let never_polled = async move {
        let _owned = staged;
        std::future::pending::<()>().await;
    };
    drop(never_polled);
    assert!(!path.exists());
}

#[tokio::test]
async fn cancellation_watch_joins_while_opening_and_on_owner_drop() {
    for owner_drop in [false, true] {
        let (sender, mut receiver) = tokio::sync::watch::channel(false);
        let mut waiter = tokio::spawn(async move {
            super::cancellation_requested(&mut receiver).await;
        });
        sender.send(false).unwrap();
        tokio::task::yield_now().await;
        assert!(
            !waiter.is_finished(),
            "false updates do not cancel an opening"
        );
        if owner_drop {
            drop(sender);
        } else {
            sender.send(true).unwrap();
        }
        let joined = tokio::time::timeout(std::time::Duration::from_secs(2), &mut waiter).await;
        if joined.is_err() {
            waiter.abort();
            let _ = waiter.await;
        }
        joined.expect("opening cancellation must join").unwrap();
    }
    let (_sender, mut receiver) = tokio::sync::watch::channel(true);
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        super::cancellation_requested(&mut receiver),
    )
    .await
    .expect("a cancellation predating opening is immediately visible");
}
