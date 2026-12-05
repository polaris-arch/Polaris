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

fn leftover(shared: &Path, uid: u32) -> UnixListener {
    let endpoint = path(shared, uid);
    fs::create_dir_all(endpoint.parent().unwrap()).unwrap();
    UnixListener::bind(&endpoint).unwrap()
}

fn is_socket(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
}

type Endpoints = UserEndpoints<UnixListener>;
const fn stamp(n: u64) -> Option<FileStamp> {
    Some((n, 0, 0, 0, 0, 0, 0))
}
#[allow(clippy::unnecessary_wraps)]
fn serve(_: u32, listener: UnixListener) -> io::Result<UnixListener> {
    Ok(listener)
}
fn stop(_: &Path, listener: UnixListener) {
    drop(listener);
}

// The helper's own uid is the administrator's: here the test's uid, root in production.
#[test]
fn sync_follows_the_authorization_set() {
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("helper.sock");
    let admin = path(&shared, uid());
    let other = path(&shared, uid() + 1);

    // A socket left by an earlier run for a uid that is no longer authorized is removed; the
    // administrator's endpoint is always served.
    drop(leftover(&shared, uid() + 1));
    let mut endpoints = Endpoints::new(shared.clone());
    endpoints.sync(stamp(1), || Ok(Vec::new()), serve, stop);
    assert!(!other.parent().unwrap().exists());
    assert!(is_socket(&admin));
    assert_eq!(mode(&admin), 0o600);
    let _client = UnixStream::connect(&admin).unwrap();

    // Unchanged stamp: nothing is re-read.
    endpoints.sync(stamp(1), || unreachable!(), serve, stop);
    endpoints.sync(stamp(2), || Ok(vec![0, uid()]), serve, stop);
    assert!(is_socket(&admin));
}

// An endpoint in service is stopped and removed once its uid is no longer authorized. The
// helper's own uid stands in as a uid nobody serves here, so the test's uid is an ordinary one.
#[test]
fn revoked_endpoint_in_service_is_stopped_and_removed() {
    use std::cell::RefCell;
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("helper.sock");
    let endpoint = path(&shared, uid());
    let stopped = RefCell::new(Vec::new());
    let stop = |path: &Path, listener: UnixListener| {
        stopped.borrow_mut().push(path.to_path_buf());
        drop(listener);
    };
    let mut endpoints = Endpoints::for_own_uid(shared.clone(), uid().wrapping_add(1));
    endpoints.sync(stamp(1), || Ok(vec![uid()]), serve, stop);
    assert!(UnixStream::connect(&endpoint).is_ok());

    endpoints.sync(stamp(2), || Ok(Vec::new()), serve, stop);
    assert_eq!(stopped.borrow().as_slice(), std::slice::from_ref(&endpoint));
    assert!(!endpoint.parent().unwrap().exists());
    assert!(UnixStream::connect(&endpoint).is_err());
}

#[test]
fn unreadable_authorization_keeps_endpoints_and_retries() {
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("helper.sock");
    let other = path(&shared, uid() + 1);
    let mut endpoints = Endpoints::new(shared.clone());
    endpoints.sync(stamp(1), || Ok(Vec::new()), serve, stop);

    let _kept = leftover(&shared, uid() + 1);
    let failed = || Err(io::Error::other("transient read failure"));
    endpoints.sync(stamp(2), failed, serve, stop);
    assert!(is_socket(&other), "a read failure is not a revocation");
    // The failed pass was not recorded: the same stamp is read again.
    endpoints.sync(stamp(2), || Ok(Vec::new()), serve, stop);
    assert!(!other.exists());
}

#[test]
fn removed_endpoint_is_rebuilt() {
    let dir = tempfile::tempdir().unwrap();
    let shared = dir.path().join("helper.sock");
    let endpoint = path(&shared, uid());
    let mut endpoints = Endpoints::new(shared.clone());
    endpoints.sync(stamp(1), || Ok(vec![uid()]), serve, stop);
    let served = || UnixStream::connect(&endpoint).is_ok();
    assert!(served());

    // Removed behind the helper's back: the next authorized shared-endpoint connection rebuilds.
    fs::remove_file(&endpoint).unwrap();
    endpoints.sync(stamp(1), || unreachable!(), serve, stop);
    assert!(!served());
    endpoints.ensure(uid(), serve, stop);
    assert!(served());
    // A live endpoint is left alone.
    let before = socket_id(&endpoint);
    endpoints.ensure(uid(), serve, stop);
    assert_eq!(socket_id(&endpoint), before);

    // A changed stamp rebuilds too.
    fs::remove_file(&endpoint).unwrap();
    endpoints.sync(stamp(2), || Ok(vec![uid()]), serve, stop);
    assert!(served());
}

// macOS: the installer creates `users/u<uid>/` and only later renames `registration` into it.
#[test]
fn registration_written_into_an_existing_directory_changes_the_stamp() {
    let dir = tempfile::tempdir().unwrap();
    let users = dir.path().join("users");
    let user = users.join("u501");
    fs::create_dir_all(&user).unwrap();
    // Endpoint directories are not registrations.
    fs::create_dir_all(users.join("501")).unwrap();
    let before = registration_stamp(&users);
    assert_eq!(before.len(), 1);
    let users_dir = crate::platform::conn_limit::file_stamp(&users);

    fs::write(user.join(".registration.new"), "record").unwrap();
    fs::rename(user.join(".registration.new"), user.join("registration")).unwrap();
    // The directory stamp alone misses it (the reconciled pass would stand) ...
    assert_eq!(crate::platform::conn_limit::file_stamp(&users), users_dir);
    // ... the registration stamp does not.
    assert_ne!(registration_stamp(&users), before);
}

#[test]
fn private_accept_loop_stops_without_a_wakeup_connection() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let endpoint = dir.path().join("helper.sock");
    let listener = UnixListener::bind(&endpoint).unwrap();
    listener.set_nonblocking(true).unwrap();
    let stopped = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stopped);
    let (accepted, served) = std::sync::mpsc::channel();
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        while let Some(stream) = accept_until(&listener, || flag.load(Ordering::Acquire)) {
            accepted.send(stream.unwrap()).unwrap();
        }
        done.send(()).unwrap();
    });
    let _client = UnixStream::connect(&endpoint).unwrap();
    served
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("connection served");
    // The socket file is gone, so no connection could wake a blocking accept.
    fs::remove_file(&endpoint).unwrap();
    stopped.store(true, Ordering::Release);
    finished
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("accept loop must exit on its stop flag alone");
}
