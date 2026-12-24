use super::*;
use crate::test_support::TestDir;

#[test]
fn ready_and_clear_share_the_same_runtime_owned_download_leaf() {
    let root = TestDir::new("polaris-dashboard-assets-");
    let override_dir = root.join("singbox-dashboard");
    let neighbor = root.join("dashboard");
    std::fs::create_dir_all(&override_dir).unwrap();
    std::fs::create_dir_all(&neighbor).unwrap();
    std::fs::write(neighbor.join("index.html"), b"unrelated").unwrap();
    assert_eq!(ready_download_override(root.path()), None);

    std::fs::write(override_dir.join("index.html"), b"local fixture").unwrap();
    std::fs::write(override_dir.join(".etag"), b"fixture").unwrap();
    assert_eq!(
        ready_download_override(root.path()),
        Some(override_dir.clone())
    );

    clear_download_override(root.path()).unwrap();
    assert!(!override_dir.exists());
    assert_eq!(ready_download_override(root.path()), None);
    assert_eq!(
        std::fs::read(neighbor.join("index.html")).unwrap(),
        b"unrelated"
    );
    clear_download_override(root.path()).unwrap();
    assert!(neighbor.exists());
}

#[test]
fn failed_clear_preserves_a_file_at_the_directory_path() {
    let root = TestDir::new("polaris-dashboard-assets-file-");
    let override_dir = root.join("singbox-dashboard");
    std::fs::write(&override_dir, b"not a directory").unwrap();
    assert_eq!(ready_download_override(root.path()), None);
    assert!(clear_download_override(root.path()).is_err());
    assert_eq!(std::fs::read(override_dir).unwrap(), b"not a directory");
}
