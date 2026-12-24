use super::*;
use crate::desktop_instance::RecallInbox;
use std::{
    env,
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

const CHILD_ID: &str = "POLARIS_WINDOWS_INSTANCE_TEST_CHILD";

fn test_identifier() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let ordinal = NEXT.fetch_add(1, Ordering::Relaxed);
    format!(
        "org.polaris.WindowsInstanceTest.{}.{ordinal}",
        std::process::id()
    )
}

fn assert_child_admission(identifier: &str, expected: &str) {
    let module = module_path!().split_once("::").unwrap().1;
    let fixture = format!("{module}::admission_child_fixture");
    let mut child = Command::new(env::current_exe().unwrap())
        .args(["--exact", &fixture, "--ignored", "--nocapture"])
        .env(CHILD_ID, identifier)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(25);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("private Windows instance fixture timed out");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let reports: Vec<_> = stdout
        .lines()
        .filter(|line| line.starts_with("admission="))
        .collect();
    assert_eq!(reports, [expected], "{stdout}");
}

#[test]
#[ignore = "launched as a private child fixture"]
fn admission_child_fixture() {
    let Ok(identifier) = env::var(CHILD_ID) else {
        return;
    };
    let runtime = Runtime::new().unwrap();
    match admit(&runtime, &identifier, || true) {
        Ok(Some(lease)) => {
            lease.release(&runtime);
            println!("admission=PRIMARY");
        }
        Ok(None) => println!("admission=FORWARDED"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            assert!(error.to_string().contains("has no ready listener"));
            println!("admission=NO_LISTENER");
        }
        Err(error)
            if error
                .to_string()
                .contains("desktop recall was not acknowledged") =>
        {
            println!("admission=REJECTED");
        }
        Err(error) => panic!("unexpected admission error: {error}"),
    }
}

#[test]
fn mutex_without_listener_cannot_admit_a_second_process() {
    let identifier = test_identifier();
    let name = wide(&format!("{identifier}-sim"));
    let mutex = unsafe { CreateMutexW(ptr::null(), 1, name.as_ptr()) };
    assert!(!mutex.is_null());
    let owner = MutexLease(mutex);
    assert_child_admission(&identifier, "admission=NO_LISTENER");
    drop(owner);
    assert_child_admission(&identifier, "admission=PRIMARY");
}

#[test]
fn forwarding_acknowledges_only_a_queued_recall_and_release_admits_a_new_owner() {
    let identifier = test_identifier();
    let runtime = Runtime::new().unwrap();
    let (inbox, receiver) = RecallInbox::new();
    let lease = admit(&runtime, &identifier, move || inbox.offer())
        .unwrap()
        .unwrap();
    assert!(receiver.try_recv().is_err());

    // Neither child may become primary while the actual window inbox is undrained.
    assert_child_admission(&identifier, "admission=FORWARDED");
    assert_child_admission(&identifier, "admission=FORWARDED");
    assert_eq!(receiver.try_recv(), Ok(()));
    assert!(receiver.try_recv().is_err());

    drop(receiver);
    assert_child_admission(&identifier, "admission=REJECTED");
    lease.release(&runtime);
    assert_child_admission(&identifier, "admission=PRIMARY");
}
