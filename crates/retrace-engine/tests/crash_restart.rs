//! Crashes a real process, which is only possible on Windows.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::Duration;

use retrace_engine::crash_restart;

const MARKER: &str = "RETRACE_CRASH_TEST_MARKER";
const CASE: &str = "RETRACE_CRASH_TEST_CASE";

/// Runs [`child`] in a process of its own and returns how it ended and whether it restarted.
fn run_child(case: &str, dir: &Path) -> (ExitStatus, bool) {
    let marker = dir.join(case);
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child", "--nocapture"])
        .env(MARKER, &marker)
        .env(CASE, case)
        .status()
        .unwrap();
    (status, marker.exists())
}

#[test]
fn child() {
    let (Some(marker), Ok(case)) = (std::env::var_os(MARKER), std::env::var(CASE)) else {
        return;
    };
    let min_uptime = match case.as_str() {
        "too_early" => Duration::from_secs(3_600),
        _ => Duration::ZERO,
    };
    let marker = PathBuf::from(marker);
    crash_restart::arm(min_uptime, move || {
        std::fs::write(&marker, "restarted").unwrap()
    })
    .unwrap();
    match case.as_str() {
        "crash" | "too_early" => {
            let nowhere = std::hint::black_box(8usize) as *mut u64;
            unsafe { nowhere.write_volatile(1) };
        }
        "stack_overflow" => {
            #[allow(unconditional_recursion)]
            fn endless(depth: u64) -> u64 {
                let block = std::hint::black_box([depth; 512]);
                endless(depth + 1) + block[0]
            }
            std::hint::black_box(endless(0));
        }
        "panic" => crash_restart::ended_by_panic(),
        "quitting" => {
            crash_restart::disarm();
            crash_restart::ended_by_panic();
        }
        _ => unreachable!(),
    }
}

#[test]
fn a_crash_starts_the_engine_again() {
    let dir = tempfile::tempdir().unwrap();
    for case in ["crash", "stack_overflow"] {
        let (status, restarted) = run_child(case, dir.path());
        assert!(!status.success(), "{case} did not crash");
        assert!(restarted, "{case} did not restart");
    }
    assert!(run_child("panic", dir.path()).1);
}

#[test]
fn an_early_crash_or_a_wanted_end_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let (status, restarted) = run_child("too_early", dir.path());
    assert!(!status.success() && !restarted);
    let (status, restarted) = run_child("quitting", dir.path());
    assert!(status.success() && !restarted);
}
