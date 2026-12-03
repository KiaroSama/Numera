use super::*;
use numera_core::ownership::{capture, resources};
use std::{process::Command, time::Duration};
fn planted(kind: &str, gated: bool) {
    let dir = fresh();
    let mut c = Command::new(support::fixture());
    c.arg("resource")
        .arg(dir.path())
        .arg(kind)
        .arg(if gated { "on" } else { "off" });
    let mut natural = None;
    let mut initial_reason = None;
    let mut natural_reason = None;
    let mut record = None;
    #[cfg(windows)]
    let mut member_diagnostics = None;
    #[cfg(not(windows))]
    let member_diagnostics = "Windows only";
    let mut limits = support::limit(Duration::from_secs(10));
    limits.cleanup = Duration::from_secs(6);
    #[cfg(windows)]
    let wall_end = std::time::Instant::now() + limits.wall;
    let out = capture::run_observed(
        &mut c,
        limits,
        || false,
        |event, tree| {
            if let capture::Observation::BeforeCleanupSample {
                leader_exited,
                natural_reason: reason,
                ..
            } = &event
            {
                initial_reason = Some(*reason);
                #[cfg(not(windows))]
                let _ = (tree, leader_exited);
                #[cfg(windows)]
                if *leader_exited && *reason == "accounting-cap" {
                    let settle_end =
                        (std::time::Instant::now() + Duration::from_secs(5)).min(wall_end);
                    while std::time::Instant::now() < settle_end {
                        if !matches!(tree.complete_job_empty(), Ok(false))
                            || matches!(tree.all_job_members_exited(), Ok(false))
                        {
                            break;
                        }
                        std::thread::sleep(
                            settle_end
                                .saturating_duration_since(std::time::Instant::now())
                                .min(Duration::from_millis(10)),
                        );
                    }
                }
            }
            if let capture::Observation::BeforeCleanup {
                record: r,
                leader_exited,
                natural_settlement,
                natural_reason: reason,
            } = event
            {
                record = Some(r);
                let settlement =
                    resources::require_natural_settlement(leader_exited, natural_settlement);
                #[cfg(windows)]
                if settlement.is_err() {
                    member_diagnostics = Some(tree.job_member_diagnostics());
                }
                natural = Some(settlement);
                natural_reason = Some(reason);
            }
        },
    )
    .expect("browser contract");
    let verdict = out.exit == 0 && (!gated || natural.as_ref().expect("browser contract").is_ok());
    if gated && kind != "clean" {
        assert!(
            !verdict,
            "planted {kind} escaped native resource gate (initial={initial_reason:?} reason={natural_reason:?} job={member_diagnostics:?})"
        );
        if kind == "file" {
            assert!(String::from_utf8_lossy(&out.stderr).contains("handles_increased=true"));
        }
        if kind == "thread" {
            assert!(String::from_utf8_lossy(&out.stderr).contains("panics=1"));
        }
        if kind == "child" {
            assert!(
                natural.expect("browser contract").is_err(),
                "live descendant was not observed before cleanup"
            );
        }
    } else {
        assert!(
            verdict,
            "clean/control fixture failed (exit={} natural={natural:?} initial={initial_reason:?} reason={natural_reason:?} job={member_diagnostics:?}): {}",
            out.exit,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert!(
        numera_core::ownership::tree::record_empty(&record.expect("browser contract"))
            .expect("browser contract"),
        "planted fixture survived gate cleanup"
    );
}
source_test!(
    test_the_gate_fails_a_planted_leak_running_subprocess,
    "tests/test_warning_gate.py::test_the_gate_fails_a_planted_leak[running subprocess]",
    {
        planted("child", true);
    }
);
source_test!(
    test_the_gate_fails_a_planted_leak_thread_failure,
    "tests/test_warning_gate.py::test_the_gate_fails_a_planted_leak[thread failure]",
    {
        planted("thread", true);
    }
);
source_test!(
    test_the_gate_fails_a_planted_leak_unclosed_file,
    "tests/test_warning_gate.py::test_the_gate_fails_a_planted_leak[unclosed file]",
    {
        planted("file", true);
    }
);
source_test!(
    test_the_planted_leak_is_otherwise_a_passing_test_running_subprocess,
    "tests/test_warning_gate.py::test_the_planted_leak_is_otherwise_a_passing_test[running subprocess]",
    {
        planted("child", false);
    }
);
source_test!(
    test_the_planted_leak_is_otherwise_a_passing_test_thread_failure,
    "tests/test_warning_gate.py::test_the_planted_leak_is_otherwise_a_passing_test[thread failure]",
    {
        planted("thread", false);
    }
);
source_test!(
    test_the_planted_leak_is_otherwise_a_passing_test_unclosed_file,
    "tests/test_warning_gate.py::test_the_planted_leak_is_otherwise_a_passing_test[unclosed file]",
    {
        planted("file", false);
    }
);
source_test!(
    test_a_clean_test_still_passes_under_the_gate,
    "tests/test_warning_gate.py::test_a_clean_test_still_passes_under_the_gate",
    {
        planted("clean", true);
    }
);
