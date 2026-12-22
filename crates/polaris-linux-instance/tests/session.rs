#![cfg(target_os = "linux")]

use polaris_linux_instance::{admit, offer_recall, Admission, AdmissionError, Launch};
use std::{
    env,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tokio::runtime::Runtime;

const TEST: &str = "second_process_only_queues";
const CHILD: &str = "POLARIS_LINUX_INSTANCE_TEST_CHILD";

fn child(id: &str, address: Option<&str>, expected: &str) {
    let mut command = Command::new(env::current_exe().unwrap());
    command
        .args(["--exact", TEST, "--ignored", "--nocapture"])
        .env(CHILD, id)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(address) = address {
        command.env("DBUS_SESSION_BUS_ADDRESS", address);
    }
    let mut process = command.spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if process.try_wait().unwrap().is_some() {
            break;
        }
        if Instant::now() > deadline {
            process.kill().unwrap();
            process.wait().unwrap();
            panic!("admission blocked on a window or dead owner");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let output = process.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let status: Vec<_> = stdout
        .lines()
        .filter(|line| line.starts_with("admission="))
        .collect();
    assert_eq!(status, [expected], "{stdout}");
}

/// `dbus-run-session -- cargo test -p polaris-linux-instance --test session -- --ignored`
#[test]
#[ignore = "requires a disposable Unix D-Bus session"]
fn second_process_only_queues() {
    let runtime = Runtime::new().unwrap();
    if let Ok(id) = env::var(CHILD) {
        let actual = runtime.block_on(admit(
            &id,
            None,
            |_| Ok(()),
            Launch::recall_only,
            Some(Duration::from_secs(2)),
        ));
        match actual {
            Ok(Admission::Primary(lease)) => {
                runtime.block_on(lease.release());
                println!("admission=PRIMARY");
            }
            Ok(Admission::Forwarded) => println!("admission=FORWARDED"),
            Err(AdmissionError::Forward(_)) => println!("admission=NO_RECEIVER"),
            Err(AdmissionError::Listen(_)) => println!("admission=NO_SESSION"),
            Err(err) => panic!("{err}"),
        }
        return;
    }

    let address = env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    assert!(address.starts_with("unix:path=/tmp/") && !address.contains(';'));
    let pid = std::process::id();
    let id = format!("org.polaris.InstanceTest.p{pid}");
    let (tx, rx) = mpsc::sync_channel(1);
    let owner = runtime.block_on(admit(
        &id,
        None,
        move |launch| {
            assert!(launch.argv.is_empty());
            assert!(launch.cwd.is_empty());
            offer_recall(&tx)
        },
        || panic!("an isolated test should own the initial name"),
        Some(Duration::from_secs(2)),
    ));
    let Admission::Primary(lease) = owner.unwrap() else {
        panic!("test endpoint already owned");
    };

    // Intentionally do not drain until both clients exit. Only one recall is
    // pending while no window consumer can run and neither child is admitted.
    child(&id, None, "admission=FORWARDED");
    child(&id, None, "admission=FORWARDED");
    assert_eq!(rx.try_recv(), Ok(()));
    assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
    drop(rx);
    child(&id, None, "admission=NO_RECEIVER");
    runtime.block_on(lease.release());

    let name = format!("{id}.SingleInstance");
    let name_only = runtime
        .block_on(
            zbus::connection::Builder::session()
                .name(name.as_str())
                .build(),
        )
        .unwrap();
    child(&id, None, "admission=NO_RECEIVER");
    runtime
        .block_on(name_only.release_name(name.as_str()))
        .unwrap();
    child(&id, None, "admission=PRIMARY");
}

#[test]
fn missing_session_never_admits_a_new_native_owner() {
    let pid = std::process::id();
    let id = format!("org.polaris.InstanceTest.p{pid}.NoSession");
    let address = format!("unix:path=/tmp/polaris-nonexistent-{pid}/bus");
    child(&id, Some(&address), "admission=NO_SESSION");
}
