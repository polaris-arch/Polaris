// CI runs unprivileged: endpoints are bound for the test's own uid, which the process may chown
// to. That another uid is refused at connect(2) needs a second account and is left to device tests.
use super::*;
use std::os::unix::net::UnixStream;

fn uid() -> u32 {
    nix::unistd::getuid().as_raw()
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

#[test]
fn bind_sets_owner_and_modes_before_serving() {
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("helper.sock");
    let listener = bind(&shared, uid()).unwrap();
    let endpoint = dir
        .path()
        .join("users")
        .join(uid().to_string())
        .join("helper.sock");
    assert_eq!(endpoint, path(&shared, uid()));
    let meta = fs::symlink_metadata(&endpoint).unwrap();
    assert!(meta.file_type().is_socket());
    assert_eq!(meta.uid(), uid());
    assert_eq!(mode(&endpoint), 0o600);
    assert_eq!(mode(endpoint.parent().unwrap()), 0o711);
    assert_eq!(mode(&dir.path().join("users")), 0o755);

    let _client = UnixStream::connect(&endpoint).unwrap();
    listener.accept().unwrap();

    // A restart finds the old socket and replaces it.
    drop(listener);
    let _again = bind(&shared, uid()).unwrap();
}

#[test]
fn bind_never_replaces_non_sockets_or_follows_symlinked_directories() {
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("helper.sock");
    let endpoint = path(&shared, uid());
    fs::create_dir_all(endpoint.parent().unwrap()).unwrap();
    fs::write(&endpoint, "keep").unwrap();
    assert!(bind(&shared, uid()).is_err());
    assert_eq!(fs::read_to_string(&endpoint).unwrap(), "keep");

    let elsewhere = tempfile::tempdir().unwrap();
    fs::remove_dir_all(endpoint.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), endpoint.parent().unwrap()).unwrap();
    assert!(bind(&shared, uid()).is_err());
    assert!(remove(&endpoint).is_err());
    assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
}

#[test]
fn sync_follows_the_authorization_set() {
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("helper.sock");
    let endpoint = path(&shared, uid());
    let stamp = |n: u64| Some((n, 0, 0, 0, 0, 0, 0));
    let serve = |_: u32, listener: UnixListener| Ok(listener);
    let stop = |_: &Path, listener: UnixListener| drop(listener);

    // A socket left by an earlier run for a uid that is no longer authorized is removed.
    drop(bind(&shared, uid()).unwrap());
    let mut endpoints = UserEndpoints::new(shared.clone());
    endpoints.sync(stamp(1), Vec::new, serve, stop);
    assert!(!endpoint.parent().unwrap().exists());

    // Root keeps the shared endpoint and never gets a private one.
    endpoints.sync(stamp(2), || vec![0, uid()], serve, stop);
    assert!(fs::symlink_metadata(&endpoint)
        .unwrap()
        .file_type()
        .is_socket());
    assert!(!dir.path().join("users/0").exists());
    let _client = UnixStream::connect(&endpoint).unwrap();

    // Unchanged stamp: nothing is re-read.
    endpoints.sync(stamp(2), || unreachable!(), serve, stop);

    endpoints.sync(stamp(3), Vec::new, serve, stop);
    assert!(!endpoint.parent().unwrap().exists());
    assert!(UnixStream::connect(&endpoint).is_err());
}
