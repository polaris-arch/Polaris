//! Local process counters only. Never sum RSS across processes or label it as footprint.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

// A queued reading is useful only for the window and diagnostic session that requested it.
static LAST_REQUEST: AtomicU64 = AtomicU64::new(0);

pub(crate) fn invalidate() {
    LAST_REQUEST.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn record(executor: &tokio::runtime::Handle, context: String) {
    let request = LAST_REQUEST.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    let requested = Instant::now();
    executor.spawn_blocking(move || {
        if LAST_REQUEST.load(Ordering::Relaxed) != request {
            return;
        }
        let queue_ms = requested.elapsed().as_millis();
        let reading = sample();
        if super::session_diagnostic_enabled() && LAST_REQUEST.load(Ordering::Relaxed) == request {
            log::debug!("{reading} queue_ms={queue_ms} {context}");
        }
    });
}

pub(crate) fn sample() -> String {
    use std::fmt::Write;
    let process = counters().unwrap_or_else(|| "memory=unavailable".into());
    let mut line = format!(
        "app_memory scope=process os={} debug_assertions={} {process}",
        std::env::consts::OS,
        cfg!(debug_assertions)
    );
    // Compare cumulative costs between samples from the same process, even if a
    // queued sample was skipped. Reclaiming buffers can increase minor faults.
    #[cfg(unix)]
    {
        use nix::sys::resource::{getrusage, UsageWho};
        use nix::sys::time::TimeValLike;
        if let Ok(usage) = getrusage(UsageWho::RUSAGE_SELF) {
            let _ = write!(
                line,
                " minor_faults={} major_faults={} cpu_us={}",
                usage.minor_page_faults(),
                usage.major_page_faults(),
                usage.user_time().num_microseconds() + usage.system_time().num_microseconds()
            );
        }
    }
    if let Some(ring) = super::LOG_RING.get().and_then(|r| r.lock().ok()) {
        let bytes: usize = ring.iter().map(|r| r.message.len()).sum();
        let _ = write!(line, " log_records={} log_text_bytes={bytes}", ring.len());
    }
    line
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn counters() -> Option<String> {
    // Reading page tables can be expensive. Both callers run on a worker.
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let rollup = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
    proc_counters(&status, &rollup)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn proc_counters(status: &str, rollup: &str) -> Option<String> {
    use std::fmt::Write;
    fn kib(input: &str, key: &str) -> Option<u64> {
        let value = input.lines().find_map(|l| l.strip_prefix(key))?;
        value.trim().strip_suffix("kB")?.trim().parse().ok()
    }
    let mut line = format!("rss_kib={}", kib(status, "VmRSS:")?);
    for (text, key, label) in [
        (status, "VmHWM:", "peak_rss"),
        (status, "RssAnon:", "anon"),
        (status, "RssFile:", "file"),
        (status, "RssShmem:", "shmem"),
        (rollup, "Pss:", "pss"),
        (rollup, "Pss_Anon:", "pss_anon"),
        (rollup, "Pss_File:", "pss_file"),
        (rollup, "Pss_Shmem:", "pss_shmem"),
        (rollup, "SwapPss:", "swap_pss"),
    ] {
        if let Some(value) = kib(text, key) {
            let _ = write!(line, " {label}_kib={value}");
        }
    }
    Some(line)
}

#[cfg(target_os = "macos")]
fn counters() -> Option<String> {
    use nix::libc;
    // SAFETY: query our own process with storage matching the requested V4 layout.
    let usage = unsafe {
        let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v4>::uninit();
        if libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V4,
            usage.as_mut_ptr().cast(),
        ) != 0
        {
            return None;
        }
        usage.assume_init()
    };
    Some(format!(
        "footprint_kib={} peak_footprint_kib={} rss_kib={}",
        usage.ri_phys_footprint / 1024,
        usage.ri_lifetime_max_phys_footprint / 1024,
        usage.ri_resident_size / 1024,
    ))
}

// Sample on the UIKit transition. A queued task may only run after resuming.
#[cfg(target_os = "ios")]
pub(crate) fn record_ios_scene(id: u64, scene: &str) {
    if log::max_level() >= log::LevelFilter::Debug && super::session_diagnostic_enabled() {
        log::debug!(
            "app_memory scope=process os=ios scene={scene} {} {}",
            counters().unwrap_or_else(|| "memory=unavailable".into()),
            crate::slint_ios::render_memory(id)
        );
    }
}

#[cfg(target_os = "ios")]
fn counters() -> Option<String> {
    extern "C" {
        fn polaris_ios_memory_footprint(peak: *mut u64, resident: *mut u64) -> u64;
    }
    let mut peak = 0;
    let mut resident = 0;
    // SAFETY: the host reads its own task synchronously and does not retain the pointer.
    let bytes = unsafe { polaris_ios_memory_footprint(&mut peak, &mut resident) };
    if bytes == 0 {
        return None;
    }
    let mut line = format!("footprint_kib={} rss_kib={}", bytes / 1024, resident / 1024);
    if peak != 0 {
        use std::fmt::Write;
        let _ = write!(line, " peak_footprint_kib={}", peak / 1024);
    }
    Some(line)
}

#[cfg(windows)]
fn counters() -> Option<String> {
    use windows_sys::Win32::System::{
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::GetCurrentProcess,
    };
    let mut info = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = std::mem::size_of_val(&info) as u32;
    // SAFETY: the extended counter structure is identified by its byte size.
    if unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut info).cast(), size) } == 0 {
        return None;
    }
    Some(format!(
        "working_set_kib={} peak_working_set_kib={} private_commit_kib={} page_faults={}",
        info.WorkingSetSize / 1024,
        info.PeakWorkingSetSize / 1024,
        info.PrivateUsage / 1024,
        info.PageFaultCount
    ))
}

#[cfg(all(test, any(target_os = "linux", target_os = "android")))]
#[test]
fn unavailable_rollup_is_not_zero_or_a_process_name() {
    let status = "Name:\tprivate\nVmRSS:\t 1024 kB\nRssAnon:\t64 kB\n";
    assert_eq!(
        proc_counters(status, "").as_deref(),
        Some("rss_kib=1024 anon_kib=64")
    );
    let rollup = "SwapPss: 2 kB\nPss: 777 kB\nPss_File: 70 kB\nPss_Anon: 707 kB\nPss_Shmem: 0 kB";
    assert_eq!(
        proc_counters(status, rollup).as_deref(),
        Some("rss_kib=1024 anon_kib=64 pss_kib=777 pss_anon_kib=707 pss_file_kib=70 pss_shmem_kib=0 swap_pss_kib=2")
    );
    assert_eq!(
        proc_counters(status, "Pss: 30 kB\nPss_File: unknown").as_deref(),
        Some("rss_kib=1024 anon_kib=64 pss_kib=30")
    );
    assert_eq!(proc_counters("VmRSS: none", rollup), None);
}
