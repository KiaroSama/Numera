//! Regression cases derived from the exact PR135 parser and run producers.
use super::{
    tests::{candidate, normalized},
    *,
};

fn refusal_failures(root: &Path, document: &Value, now: f64) -> io::Result<Vec<&'static str>> {
    let path = root.join("product-workflow-runs/fixture.json");
    let sidecar = root.join("product-workflow-results/fixture.json");
    write(&path, document)?;
    let original = std::fs::read(&path)?;
    let store = ProductStore(root);
    let history = store.runs()?;
    let mut failures = Vec::new();
    if !history[0].artifacts.is_empty() {
        failures.push("history returned content");
    }
    let result = store.retained("fixture", now);
    if result.as_ref().err().and_then(error_code) != Some("result_unavailable") {
        failures.push("invalid record became available or expired");
    }
    if std::fs::read(&path)? != original {
        failures.push("original evidence changed");
    }
    if sidecar.exists() {
        failures.push("invalid sidecar was created");
    }
    Ok(failures)
}

#[test]
fn legacy_candidate_impossible_parser_outputs_preserve_live_and_expired_evidence() -> io::Result<()>
{
    let temporary = crate::common::TempDirectory::new("legacy-parser-contract")?;
    let now = crate::native_entry::now()?;
    let mut failures = Vec::new();
    for expired in [false, true] {
        for damage in [
            "201-cells",
            "two-success-rows",
            "33000-bytes",
            "unicode-byte-overflow",
            "five-warnings",
            "129-byte-warning",
            "failed-rows",
            "cancelled-rows",
            "invalid-selector-rows",
            "summary-overflow",
            "unexplained-truncation",
        ] {
            let age = if expired { TTL_SECONDS + 60.0 } else { 60.0 };
            let mut document = candidate(now - age)?;
            match damage {
                "201-cells" => {
                    document["artifacts"][0]["result"]["rows"] = json!([vec!["x"; 201]]);
                    document["per_profile_results"][0]["steps"][0]["matches"] = json!(201);
                }
                "two-success-rows" => {
                    document["artifacts"][0]["result"]["rows"] =
                        json!([["selected-one"], ["selected-two"]])
                }
                "33000-bytes" | "unicode-byte-overflow" => {
                    let value = if damage == "33000-bytes" {
                        "x".repeat(33000)
                    } else {
                        "🙂".repeat(8193)
                    };
                    document["artifacts"][0]["result"]["rows"] = json!([[value]]);
                    document["per_profile_results"][0]["steps"][0]["matches"] = json!(1);
                }
                "five-warnings" => {
                    document["artifacts"][0]["result"]["warnings"] =
                        json!(vec!["bounded warning"; 5])
                }
                "129-byte-warning" => {
                    document["artifacts"][0]["result"]["warnings"] =
                        json!([format!("{}x", "🙂".repeat(32))])
                }
                "failed-rows" | "cancelled-rows" | "invalid-selector-rows" => {
                    let status = if damage == "failed-rows" {
                        "failed"
                    } else if damage == "cancelled-rows" {
                        "cancelled"
                    } else {
                        "invalid_selector"
                    };
                    let outcome = if status == "cancelled" {
                        "cancelled"
                    } else {
                        "failed"
                    };
                    document["outcome"] = json!(outcome);
                    document["cancelled"] = json!(status == "cancelled");
                    document["per_profile_results"][0]["outcome"] = json!(outcome);
                    document["per_profile_results"][0]["steps"][0]["outcome"] = json!(outcome);
                    document["per_profile_results"][0]["steps"][0]["status"] = json!(status);
                    document["artifacts"][0]["result"]["status"] = json!(status);
                }
                "summary-overflow" => {
                    document["per_profile_results"][0]["steps"][0]["matches"] = json!(201);
                    document["per_profile_results"][0]["steps"][0]["truncated"] = json!(true);
                    document["artifacts"][0]["result"]["truncated"] = json!(true);
                    document["artifacts"][0]["result"]["warnings"] = json!([TRUNCATION_WARNING]);
                }
                "unexplained-truncation" => {
                    document["artifacts"][0]["result"]["rows"] = json!([["selected-one"]]);
                    document["artifacts"][0]["result"]["truncated"] = json!(true);
                    document["per_profile_results"][0]["steps"][0]["truncated"] = json!(true);
                }
                _ => unreachable!(),
            }
            let label = format!("{damage}-expired-{expired}");
            for failure in refusal_failures(&temporary.path().join(&label), &document, now)? {
                failures.push(format!("{label}: {failure}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    temporary.cleanup()
}

#[test]
fn legacy_candidate_impossible_aggregates_preserve_live_and_expired_evidence() -> io::Result<()> {
    let temporary = crate::common::TempDirectory::new("legacy-aggregate-contract")?;
    let now = crate::native_entry::now()?;
    let mut failures = Vec::new();
    for expired in [false, true] {
        for damage in [
            "run-failed",
            "profile-failed",
            "false-cancellation",
            "ignored-cancellation",
            "premature-stale-recovery",
            "missing-cancel-flag",
            "continued-after-failure",
        ] {
            let age = if expired { TTL_SECONDS + 60.0 } else { 60.0 };
            let mut document = candidate(now - age)?;
            match damage {
                "run-failed" => document["outcome"] = json!("failed"),
                "profile-failed" => {
                    document["outcome"] = json!("failed");
                    document["per_profile_results"][0]["outcome"] = json!("failed");
                }
                "false-cancellation" => document["outcome"] = json!("cancelled"),
                "ignored-cancellation" => document["cancelled"] = json!(true),
                "premature-stale-recovery" => document["outcome"] = json!("outcome_unknown"),
                "missing-cancel-flag" => {
                    document["outcome"] = json!("cancelled");
                    document["per_profile_results"]
                        .as_array_mut()
                        .expect("Profiles")
                        .push(
                            json!({"profile_id":"second-profile","outcome":"cancelled","steps":[]}),
                        );
                }
                "continued-after-failure" => {
                    let mut second_artifact = document["artifacts"][0].clone();
                    second_artifact["step"] = json!(2);
                    second_artifact["result"]["job_id"] = json!("second-step");
                    let mut second_step = document["per_profile_results"][0]["steps"][0].clone();
                    second_step["step"] = json!(2);
                    second_step["artifact_index"] = json!(1);
                    document["artifacts"][0]["result"]["status"] = json!("unavailable");
                    document["artifacts"][0]["result"]["rows"] = json!([]);
                    document["per_profile_results"][0]["steps"][0]["outcome"] = json!("failed");
                    document["per_profile_results"][0]["steps"][0]["status"] = json!("unavailable");
                    document["per_profile_results"][0]["steps"][0]["matches"] = json!(0);
                    document["artifacts"]
                        .as_array_mut()
                        .expect("Artifacts")
                        .push(second_artifact);
                    document["per_profile_results"][0]["steps"]
                        .as_array_mut()
                        .expect("Steps")
                        .push(second_step);
                    document["per_profile_results"][0]["outcome"] = json!("partial");
                    document["outcome"] = json!("partial");
                }
                _ => unreachable!(),
            }
            let label = format!("{damage}-expired-{expired}");
            for failure in refusal_failures(&temporary.path().join(&label), &document, now)? {
                failures.push(format!("{label}: {failure}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    temporary.cleanup()
}

#[cfg(feature = "test-support")]
#[test]
fn legacy_candidate_expired_summary_failure_never_leaves_a_sidecar() -> io::Result<()> {
    let temporary = crate::common::TempDirectory::new("legacy-expired-publication")?;
    let now = crate::native_entry::now()?;
    let mut failures = Vec::new();
    for copied in [false, true] {
        let root = temporary.path().join(format!("copied-{copied}"));
        let path = root.join("product-workflow-runs/fixture.json");
        let sidecar = root.join("product-workflow-results/fixture.json");
        let document = candidate(now - TTL_SECONDS - 60.0)?;
        write(&path, &document)?;
        if copied {
            write(&sidecar, &normalized(&document))?;
        }
        let original = std::fs::read(&path)?;
        let checked = path.clone();
        let result = crate::vault::testing::with_observer(
            move |event| {
                if event.operation == "before-atomic-write" && event.path == checked {
                    return Err(io::Error::other("Controlled summary publication failure"));
                }
                Ok(crate::vault::testing::Action::Continue)
            },
            || ProductStore(&root).runs(),
        );
        assert!(
            result.is_err(),
            "The summary publication fault was not observed"
        );
        assert_eq!(
            std::fs::read(&path)?,
            original,
            "Failed publication changed its source"
        );
        if sidecar.exists() {
            failures.push(format!(
                "copied-{copied}: expired sidecar survived failed summary publication"
            ));
        }
        assert!(ProductStore(&root).runs()?[0].artifacts.is_empty());
        assert!(!sidecar.exists());
        assert_eq!(
            error_code(
                &ProductStore(&root)
                    .retained("fixture", now)
                    .expect_err("Expired candidate")
            ),
            Some("result_expired")
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    temporary.cleanup()
}

#[test]
fn legacy_candidate_real_boundaries_and_cancellation_recovery_remain_supported() -> io::Result<()> {
    let temporary = crate::common::TempDirectory::new("legacy-valid-producers")?;
    let now = crate::native_entry::now()?;
    for case in [
        "parser-limits",
        "late-cancellation",
        "stale-checkpoint",
        "stale-cancelled-checkpoint",
        "empty-failed-profile",
        "empty-cancelled-profile",
        "uncertain-cancellation",
    ] {
        let root = temporary.path().join(case);
        let mut document = candidate(now - 90.0)?;
        match case {
            "parser-limits" => {
                let mut row = vec![String::new(); 200];
                row[199] = "🙂".repeat(8192);
                document["artifacts"][0]["result"]["rows"] = json!([row]);
                document["artifacts"][0]["result"]["warnings"] = json!(vec!["🙂".repeat(32); 4]);
                document["per_profile_results"][0]["steps"][0]["matches"] = json!(200);
            }
            "late-cancellation" => {
                document["cancelled"] = json!(true);
                document["outcome"] = json!("cancelled");
            }
            "stale-checkpoint" => {
                document["outcome"] = json!("outcome_unknown");
                document["finished_at"] = json!(now);
            }
            "stale-cancelled-checkpoint" => {
                document["outcome"] = json!("outcome_unknown");
                document["finished_at"] = json!(now);
                document["per_profile_results"]
                    .as_array_mut()
                    .expect("Profiles")
                    .push(json!({"profile_id":"second-profile","outcome":"cancelled","steps":[]}));
            }
            "empty-failed-profile" | "empty-cancelled-profile" => {
                let outcome = if case == "empty-failed-profile" {
                    "failed"
                } else {
                    "cancelled"
                };
                document["per_profile_results"]
                    .as_array_mut()
                    .expect("Profiles")
                    .push(json!({"profile_id":"second-profile","outcome":outcome,"steps":[]}));
                document["cancelled"] = json!(outcome == "cancelled");
                document["outcome"] = json!(if outcome == "cancelled" {
                    "cancelled"
                } else {
                    "partial"
                });
            }
            "uncertain-cancellation" => {
                document["cancelled"] = json!(true);
                document["outcome"] = json!("outcome_unknown");
                document["per_profile_results"][0]["outcome"] = json!("outcome_unknown");
                document["per_profile_results"][0]["steps"][0]["outcome"] =
                    json!("outcome_unknown");
                document["per_profile_results"][0]["steps"][0]["status"] = json!("outcome_unknown");
                document["per_profile_results"][0]["steps"][0]["matches"] = json!(0);
                document["artifacts"][0]["result"]["status"] = json!("outcome_unknown");
                document["artifacts"][0]["result"]["rows"] = json!([]);
            }
            _ => unreachable!(),
        }
        write(&root.join("product-workflow-runs/fixture.json"), &document)?;
        assert_eq!(
            ProductStore(&root).retained("fixture", now)?["artifacts"],
            normalized(&document),
            "{case}"
        );
    }
    temporary.cleanup()
}

fn checkpoint(started: f64) -> io::Result<Value> {
    let mut document = candidate(started)?;
    document["status"] = json!("running");
    document["outcome"] = Value::Null;
    document["finished_at"] = Value::Null;
    Ok(document)
}

#[test]
fn legacy_candidate_running_checkpoints_recover_without_renewing_retention() -> io::Result<()> {
    use crate::browser::workflows::{WorkflowOutcome, product::RunStatus};
    let temporary = crate::common::TempDirectory::new("legacy-running-recovery")?;
    let now = crate::native_entry::now()?;
    for (name, age) in [
        ("after-grace", 80.001),
        ("live", 120.0),
        ("expired", TTL_SECONDS + 120.0),
    ] {
        for copied in [false, true] {
            let root = temporary.path().join(format!("{name}-{copied}"));
            let path = root.join("product-workflow-runs/fixture.json");
            let sidecar = root.join("product-workflow-results/fixture.json");
            let document = checkpoint(now - age)?;
            write(&path, &document)?;
            if copied {
                write(&sidecar, &normalized(&document))?;
            }
            let store = ProductStore(&root);
            let run = store.load_run_at("fixture", now)?;
            assert_eq!(
                run.status,
                RunStatus::Completed,
                "Stale {name} checkpoint remained running"
            );
            assert_eq!(run.outcome, Some(WorkflowOutcome::OutcomeUnknown));
            assert_eq!(run.finished_at, Some(now));
            assert_eq!(run.result_expires_at, Some(now - age + TTL_SECONDS));
            assert!(run.artifacts.is_empty());
            let persisted: Value = read(&path)?;
            assert_eq!(persisted["status"], "completed");
            assert_eq!(persisted["outcome"], "outcome_unknown");
            assert_eq!(
                persisted["per_profile_results"],
                document["per_profile_results"]
            );
            assert_eq!(persisted["artifacts"], json!([]));
            if age < TTL_SECONDS {
                assert_eq!(
                    store.retained("fixture", now)?["artifacts"],
                    normalized(&document)
                );
            } else {
                assert_eq!(
                    error_code(
                        &store
                            .retained("fixture", now)
                            .expect_err("Expired checkpoint")
                    ),
                    Some("result_expired")
                );
                assert!(!sidecar.exists());
            }
            let bytes = std::fs::read(&path)?;
            let restarted = ProductStore(&root);
            assert_eq!(
                restarted.load_run_at("fixture", now + 1.0)?.finished_at,
                Some(now)
            );
            assert_eq!(
                restarted.runs()?[0].result_expires_at,
                Some(now - age + TTL_SECONDS)
            );
            assert_eq!(
                std::fs::read(&path)?,
                bytes,
                "Recovery repeated or renewed its deadline"
            );
        }
    }
    #[cfg(feature = "test-support")]
    for (name, age) in [
        ("live-fault", 120.0),
        ("expired-fault", TTL_SECONDS + 120.0),
    ] {
        for copied in [false, true] {
            let root = temporary.path().join(format!("{name}-{copied}"));
            let path = root.join("product-workflow-runs/fixture.json");
            let sidecar = root.join("product-workflow-results/fixture.json");
            let document = checkpoint(now - age)?;
            write(&path, &document)?;
            if copied {
                write(&sidecar, &normalized(&document))?;
            }
            let original = std::fs::read(&path)?;
            let checked = path.clone();
            let result = crate::vault::testing::with_observer(
                move |event| {
                    if event.operation == "before-atomic-write" && event.path == checked {
                        return Err(io::Error::other("Controlled checkpoint summary failure"));
                    }
                    Ok(crate::vault::testing::Action::Continue)
                },
                || ProductStore(&root).load_run_at("fixture", now),
            );
            assert!(
                result.is_err(),
                "Checkpoint publication fault was not reached"
            );
            assert_eq!(std::fs::read(&path)?, original);
            if age < TTL_SECONDS {
                assert_eq!(read::<Value>(&sidecar)?, normalized(&document));
            } else {
                assert!(!sidecar.exists());
            }
            let retried = ProductStore(&root).load_run_at("fixture", now + 1.0)?;
            assert_eq!(retried.status, RunStatus::Completed);
            assert_eq!(retried.result_expires_at, Some(now - age + TTL_SECONDS));
        }
    }
    temporary.cleanup()
}

#[test]
fn legacy_candidate_running_checkpoint_controls_preserve_original_evidence() -> io::Result<()> {
    use crate::browser::workflows::product::RunStatus;
    let temporary = crate::common::TempDirectory::new("legacy-running-controls")?;
    let now = crate::native_entry::now()?;
    for case in [
        "recent",
        "exact-grace",
        "future",
        "negative-start",
        "unknown-run-field",
        "unknown-artifact-field",
        "invalid-parser-bound",
        "contradictory-outcome",
        "contradictory-finish",
        "missing-outcome",
        "missing-finish",
        "no-consent",
        "current-expiry",
        "conflict-live",
        "conflict-expired",
    ] {
        let age = match case {
            "recent" => 10.0,
            "exact-grace" => 80.0,
            "future" => -10.0,
            "conflict-expired" => TTL_SECONDS + 120.0,
            _ => 120.0,
        };
        let root = temporary.path().join(case);
        let path = root.join("product-workflow-runs/fixture.json");
        let sidecar = root.join("product-workflow-results/fixture.json");
        let mut document = checkpoint(now - age)?;
        match case {
            "negative-start" => document["started_at"] = json!(-1.0),
            "unknown-run-field" => document["unknown"] = json!("preserve-original"),
            "unknown-artifact-field" => document["artifacts"][0]["unknown"] = json!(true),
            "invalid-parser-bound" => {
                document["artifacts"][0]["result"]["rows"] = json!([vec!["x"; 201]]);
                document["per_profile_results"][0]["steps"][0]["matches"] = json!(201);
            }
            "contradictory-outcome" => document["outcome"] = json!("succeeded"),
            "contradictory-finish" => document["finished_at"] = json!(now - age + 0.5),
            "missing-outcome" => {
                document
                    .as_object_mut()
                    .expect("Checkpoint")
                    .remove("outcome");
            }
            "missing-finish" => {
                document
                    .as_object_mut()
                    .expect("Checkpoint")
                    .remove("finished_at");
            }
            "no-consent" => document["retain_results"] = json!(false),
            "current-expiry" => document["result_expires_at"] = json!(now + TTL_SECONDS),
            _ => {}
        }
        write(&path, &document)?;
        let original = std::fs::read(&path)?;
        let conflict = case.starts_with("conflict-");
        if conflict {
            write(&sidecar, &json!([{"different":"preserve-sidecar"}]))?;
        }
        let sidecar_bytes = conflict.then(|| std::fs::read(&sidecar)).transpose()?;
        let store = ProductStore(&root);
        let run = store.load_run_at("fixture", now)?;
        assert_eq!(run.status, RunStatus::Running, "Changed {case} checkpoint");
        assert!(summary(run).artifacts.is_empty());
        assert_eq!(
            error_code(
                &store
                    .retained("fixture", now)
                    .expect_err("Unsupported checkpoint")
            ),
            Some("result_unavailable"),
            "{case}"
        );
        assert_eq!(std::fs::read(&path)?, original, "Changed {case} source");
        if let Some(bytes) = sidecar_bytes {
            assert_eq!(std::fs::read(&sidecar)?, bytes, "Changed {case} conflict");
        } else {
            assert!(!sidecar.exists(), "Created {case} sidecar");
        }
    }
    temporary.cleanup()
}
