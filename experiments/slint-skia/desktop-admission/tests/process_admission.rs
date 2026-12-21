#![cfg(target_os = "linux")]

use polaris_desktop_admission_proof::{try_acquire, AdmissionError, ProofProfile};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::fs::{symlink, PermissionsExt},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

struct Participant {
    child: Child,
    notices: Receiver<String>,
}

impl Participant {
    fn arm(profile: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_admission-fixture"))
            .arg(profile)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn real contender process");
        let stdout = child.stdout.take().unwrap();
        let (tx, notices) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let participant = Self { child, notices };
        assert_eq!(participant.notice(), "ARMED");
        participant
    }

    fn notice(&self) -> String {
        self.notices
            .recv_timeout(Duration::from_secs(5))
            .expect("child event")
    }

    fn go(&mut self) {
        self.child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"go\n")
            .unwrap();
    }

    fn exit(&mut self) -> ExitStatus {
        self.child.stdin.take();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "child failed to exit");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Participant {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn two_armed_launchers_publish_exactly_one_owner() {
    let profile = ProofProfile::create().unwrap();
    let mut a = Participant::arm(profile.path());
    let mut b = Participant::arm(profile.path());
    a.go();
    b.go();
    let notices = (a.notice(), b.notice());
    match (notices.0.as_str(), notices.1.as_str()) {
        ("OWNED", "BUSY") => {
            assert_eq!(b.exit().code(), Some(75));
            assert!(a.exit().success());
        }
        ("BUSY", "OWNED") => {
            assert_eq!(a.exit().code(), Some(75));
            assert!(b.exit().success());
        }
        _ => panic!("unexpected contender responses: {notices:?}"),
    }
    let _successor = try_acquire(profile.path()).unwrap();
}

#[test]
fn contender_cannot_start_during_held_pre_ready_stage() {
    let profile = ProofProfile::create().unwrap();
    let mut owner = Participant::arm(profile.path());
    owner.go();
    assert_eq!(owner.notice(), "OWNED");
    // There is still no listener, UI, or initialized service in this fixture.
    let mut contender = Participant::arm(profile.path());
    contender.go();
    assert_eq!(contender.notice(), "BUSY");
    assert_eq!(contender.exit().code(), Some(75));
    assert!(matches!(
        try_acquire(profile.path()),
        Err(AdmissionError::Contended)
    ));
    assert!(owner.exit().success());
    let _successor = try_acquire(profile.path()).unwrap();
}

#[test]
fn forced_owner_exit_releases_lease_without_lock_file_cleanup() {
    let profile = ProofProfile::create().unwrap();
    let mut owner = Participant::arm(profile.path());
    owner.go();
    assert_eq!(owner.notice(), "OWNED");
    owner.child.kill().unwrap();
    assert!(!owner.exit().success());
    let _successor = try_acquire(profile.path()).unwrap();
    assert_eq!(fs::read_dir(profile.path()).unwrap().count(), 1);
}

#[test]
fn two_proof_profiles_are_independent_and_busy_does_not_touch_files() {
    let left = ProofProfile::create().unwrap();
    let right = ProofProfile::create().unwrap();
    let _left = try_acquire(left.path()).unwrap();
    let _right = try_acquire(right.path()).unwrap();
    assert!(matches!(
        try_acquire(left.path()),
        Err(AdmissionError::Contended)
    ));
    let names = fs::read_dir(left.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(names.len(), 1);
    assert_eq!(names[0], ".isolated-desktop-proof");
}

#[test]
fn aliases_nonproof_and_unsafe_mode_are_never_admitted() {
    let profile = ProofProfile::create().unwrap();
    let alias_group = tempfile::tempdir().unwrap();
    let alias = alias_group.path().join("polaris-admission-proof-alias");
    symlink(profile.path(), &alias).unwrap();
    assert!(matches!(
        try_acquire(&alias),
        Err(AdmissionError::NotProofProfile)
    ));
    assert!(matches!(
        try_acquire(alias_group.path()),
        Err(AdmissionError::NotProofProfile)
    ));
    assert!(matches!(
        try_acquire(&profile.path().join(".")),
        Err(AdmissionError::NotProofProfile)
    ));
    fs::set_permissions(profile.path(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(
        try_acquire(profile.path()),
        Err(AdmissionError::NotProofProfile)
    ));
}
