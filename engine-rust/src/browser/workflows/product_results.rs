//! Bound selected extraction results separately from raw HTML and diagnostics.
use super::{ProductStep, ProductStore, ProductWorkflowRun, read, write};
use crate::{integrations::worker_protocol::ExtractResult, storage::locks::DataLock};
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};

#[path = "product_results_legacy.rs"]
mod legacy;

pub(super) const TTL_SECONDS: f64 = 86_400.0;
const MAX_ARTIFACT_BYTES: usize = 64 * 1024;
const TRUNCATION_WARNING: &str = "Workflow result preview reached its 64 KiB limit";

pub(super) fn append(
    run: &mut ProductWorkflowRun,
    profile: &str,
    index: usize,
    step: &ProductStep,
    mut result: ExtractResult,
) -> io::Result<(Option<usize>, bool)> {
    if result.status != crate::integrations::worker_protocol::ExtractStatus::Succeeded {
        return Ok((None, result.truncated));
    }
    let used = serde_json::to_vec(&run.artifacts)?.len();
    let available = MAX_ARTIFACT_BYTES
        .saturating_sub(used)
        .saturating_sub(usize::from(!run.artifacts.is_empty()));
    loop {
        let artifact = json!({"profile_id":profile,"step":index,"step_index":index,"origin":step.origin,"selector":step.selector,
            "workflow_revision":run.workflow_revision,"page_ref":result.page_ref,"runtime_version":result.runtime_version,
            "runtime_generation":result.runtime_generation,"truncated":result.truncated,"warnings":result.warnings,
            "expires_at":run.result_expires_at,"result":result});
        let encoded = serde_json::to_vec(&artifact)?.len();
        if encoded <= available {
            let position = run.artifacts.len();
            let truncated = result.truncated;
            run.artifacts.push(artifact);
            return Ok((Some(position), truncated));
        }
        result.truncated = true;
        if !result
            .warnings
            .iter()
            .any(|warning| warning == TRUNCATION_WARNING)
        {
            result.warnings.truncate(3);
            result.warnings.push(TRUNCATION_WARNING.into());
        }
        if result.links.pop().is_some() {
            continue;
        }
        let Some(row) = result.rows.iter_mut().rev().find(|row| !row.is_empty()) else {
            return Ok((None, true));
        };
        let value = row.last_mut().expect("Selected a nonempty row");
        let mut keep = value
            .len()
            .saturating_sub(encoded.saturating_sub(available).max(1));
        while !value.is_char_boundary(keep) {
            keep -= 1;
        }
        value.truncate(keep);
        if value.is_empty() {
            row.pop();
        }
    }
}

pub(super) fn persist(path: &Path, retained: &Path, run: &ProductWorkflowRun) -> io::Result<()> {
    if run.retain_results && !run.artifacts.is_empty() {
        write(retained, &run.artifacts)?;
    }
    let mut document = serde_json::to_value(run)?;
    document["artifacts"] = json!([]);
    if !run.retain_results
        && let Some(profiles) = document["per_profile_results"].as_array_mut()
    {
        for profile in profiles {
            if let Some(steps) = profile["steps"].as_array_mut() {
                for step in steps {
                    step["artifact_index"] = Value::Null;
                }
            }
        }
    }
    write(path, &document)
}

pub(super) fn summary(mut run: ProductWorkflowRun) -> ProductWorkflowRun {
    let linked = run.retain_results && run.result_expires_at.is_some() && run.artifacts.is_empty();
    run.artifacts.clear();
    if !linked {
        for profile in &mut run.per_profile_results {
            for step in &mut profile.steps {
                step.artifact_index = None;
            }
        }
    }
    run
}

// The caller holds the run's DataLock across both atomic writes and expiry cleanup.
pub(super) fn migrate(
    path: &Path,
    retained: &Path,
    mut document: Value,
    run: &mut ProductWorkflowRun,
    now: f64,
) -> io::Result<()> {
    if run.status == super::RunStatus::Running {
        if document.get("outcome") != Some(&Value::Null)
            || document.get("finished_at") != Some(&Value::Null)
            || !now.is_finite()
            || !run.started_at.is_finite()
            || now - run.started_at <= legacy::RECOVERY_SECONDS
        {
            return Ok(());
        }
        // Project the prior stale-checkpoint transition without changing either source yet.
        document["status"] = json!("completed");
        document["outcome"] = json!("outcome_unknown");
        document["finished_at"] = json!(now);
    }
    let mut prepared: ProductWorkflowRun = serde_json::from_value(document.clone())?;
    let Some((expires, artifacts)) = legacy::normalize(&document, &prepared, now) else {
        return Ok(());
    };
    let present = match read::<Vec<Value>>(retained) {
        Ok(existing) if existing == artifacts => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        // Preserve both sources when an interrupted migration cannot be proven identical.
        _ => return Ok(()),
    };
    if now >= expires {
        // Keep the inline source as the retry trigger until expired cleanup succeeds.
        if present {
            match std::fs::remove_file(retained) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    } else if !present {
        write(retained, &artifacts)?;
    }
    document["artifacts"] = json!([]);
    document["result_expires_at"] = json!(expires);
    write(path, &document)?;
    prepared.artifacts.clear();
    prepared.result_expires_at = Some(expires);
    *run = prepared;
    Ok(())
}

#[derive(Debug)]
pub(crate) struct Expired;
impl std::fmt::Display for Expired {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("The retained workflow results expired")
    }
}
impl std::error::Error for Expired {}

pub(crate) fn error_code(error: &io::Error) -> Option<&'static str> {
    if error.get_ref().is_some_and(|error| error.is::<Expired>()) {
        Some("result_expired")
    } else if error.kind() == io::ErrorKind::NotFound {
        Some("result_unavailable")
    } else {
        None
    }
}

impl ProductStore<'_> {
    pub(crate) fn retained(&self, id: &str, now: f64) -> io::Result<Value> {
        let lock = DataLock::for_file(&self.run_path(id)?)?;
        let _guard = lock.acquire(Duration::from_secs(2))?;
        let run = self.load_run_at(id, now)?;
        if !run.retain_results || !run.artifacts.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "No supported retained workflow results; original evidence is unchanged",
            ));
        }
        let expires = run.result_expires_at.ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, "No retained workflow results")
        })?;
        let path = self
            .0
            .join("product-workflow-results")
            .join(format!("{id}.json"));
        if now >= expires {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            return Err(io::Error::other(Expired));
        }
        let artifacts: Vec<Value> = read(&path)?;
        if serde_json::to_vec(&artifacts)?.len() > MAX_ARTIFACT_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Retained results exceed their size limit",
            ));
        }
        Ok(
            json!({"run_id":run.run_id,"workflow_id":run.workflow_id,"workflow_revision":run.workflow_revision,
            "status":run.status,"expires_at":expires,"expired":false,"artifacts":artifacts,"steps":run.per_profile_results}),
        )
    }

    pub(crate) fn export_retained(&self, id: &str, format: &str, now: f64) -> io::Result<Value> {
        let retained = self.retained(id, now)?;
        let artifacts = retained["artifacts"]
            .as_array()
            .ok_or_else(|| io::Error::other("Retained artifacts missing"))?;
        let count = artifacts.len();
        let content = match format {
            "json" => serde_json::to_string(&retained["artifacts"])?,
            "csv" => {
                let mut csv = String::from("profile_id,step_index,rows\r\n");
                for artifact in artifacts {
                    let profile = artifact["profile_id"]
                        .as_str()
                        .unwrap_or("")
                        .replace('"', "\"\"");
                    let index = artifact["step_index"].as_u64().unwrap_or(0);
                    let rows = artifact["result"]["rows"].to_string().replace('"', "\"\"");
                    use std::fmt::Write;
                    write!(csv, "\"{profile}\",{index},\"{rows}\"\r\n")
                        .map_err(io::Error::other)?;
                }
                csv
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Use JSON or CSV export format",
                ));
            }
        };
        Ok(
            json!({"format":format,"content":content,"count":count,"workflow_revision":retained["workflow_revision"],"run_id":id}),
        )
    }
}

#[cfg(test)]
#[path = "product_results_legacy_review_tests.rs"]
mod legacy_review_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::worker_protocol::ExtractStatus;

    fn run() -> ProductWorkflowRun {
        serde_json::from_value(json!({"run_id":"fixture","workflow_id":"extract","workflow_revision":1,"mode":"extract","status":"running","outcome":null,"started_at":0.0,"finished_at":null,"cancelled":false,"per_profile_results":[],"artifacts":[]})).expect("Valid synthetic workflow run")
    }

    fn result(text: String) -> ExtractResult {
        ExtractResult {
            schema_version: 1,
            job_id: "fixture".into(),
            status: ExtractStatus::Succeeded,
            rows: vec![vec![text]],
            warnings: vec![],
            truncated: false,
            runtime_version: Some("0.5.2".into()),
            runtime_generation: None,
            page_ref: None,
            session_generation: None,
            links: vec![],
            failure_code: None,
        }
    }

    pub(super) fn candidate(started: f64) -> io::Result<Value> {
        let mut document: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/product-workflow-pr135-inline.json"
        ))?;
        document["run_id"] = json!("fixture");
        document["started_at"] = json!(started);
        document["finished_at"] = json!(started + 0.5);
        Ok(document)
    }

    pub(super) fn normalized(document: &Value) -> Value {
        let mut artifacts = document["artifacts"].clone();
        for artifact in artifacts.as_array_mut().expect("Candidate artifacts") {
            artifact["step_index"] = artifact["step"].clone();
        }
        artifacts
    }

    fn budgeted_candidate(started: f64, bytes: usize, normalized_size: bool) -> io::Result<Value> {
        let mut document = candidate(started)?;
        document["artifacts"][0]["result"]["rows"] = json!([[""]]);
        document["per_profile_results"][0]["steps"][0]["matches"] = json!(1);
        let mut second = document["artifacts"][0].clone();
        second["step"] = json!(2);
        second["result"]["job_id"] = json!("second-step");
        document["artifacts"]
            .as_array_mut()
            .expect("Artifacts")
            .push(second);
        let mut second = document["per_profile_results"][0]["steps"][0].clone();
        second["step"] = json!(2);
        second["artifact_index"] = json!(1);
        document["per_profile_results"][0]["steps"]
            .as_array_mut()
            .expect("Steps")
            .push(second);
        let encoded = if normalized_size {
            normalized(&document)
        } else {
            document["artifacts"].clone()
        };
        let remaining = bytes - serde_json::to_vec(&encoded)?.len();
        for (index, count) in [remaining / 2, remaining - remaining / 2]
            .into_iter()
            .enumerate()
        {
            assert!(
                count <= 32768,
                "Each prior parser result has its own 32 KiB bound"
            );
            document["artifacts"][index]["result"]["rows"][0][0] = json!("x".repeat(count));
        }
        Ok(document)
    }

    #[test]
    fn legacy_candidate_results_migrate_once_with_original_expiry() -> io::Result<()> {
        let temporary = crate::common::TempDirectory::new("workflow-candidate-live")?;
        let root = temporary.path();
        let now = crate::native_entry::now()?;
        let started = now - 60.0;
        let document = candidate(started)?;
        let path = root.join("product-workflow-runs/fixture.json");
        let sidecar = root.join("product-workflow-results/fixture.json");
        write(&path, &document)?;
        let store = ProductStore(root);
        let history = store.runs()?;
        assert!(
            history[0].artifacts.is_empty(),
            "History exposed legacy content"
        );
        assert_eq!(history[0].result_expires_at, Some(started + TTL_SECONDS));
        let persisted: Value = read(&path)?;
        assert_eq!(persisted["artifacts"], json!([]));
        assert_eq!(persisted["started_at"], document["started_at"]);
        assert_eq!(
            persisted["per_profile_results"],
            document["per_profile_results"]
        );
        assert!(!std::fs::read_to_string(&path)?.contains("selected-one"));
        let retained = store.retained("fixture", now)?;
        assert_eq!(retained["artifacts"], normalized(&document));
        assert_eq!(retained["expires_at"], started + TTL_SECONDS);
        assert_eq!(retained["workflow_revision"], 2);
        assert_eq!(
            store.export_retained("fixture", "csv", now)?["content"],
            "profile_id,step_index,rows\r\n\"70646afdab3e\",1,\"[[\"\"selected-one\"\",\"\"selected-two\"\"]]\"\r\n"
        );
        let source_bytes = std::fs::read(&path)?;
        let sidecar_bytes = std::fs::read(&sidecar)?;
        let restarted = ProductStore(root);
        assert_eq!(restarted.retained("fixture", now + 1.0)?, retained);
        assert!(restarted.runs()?[0].artifacts.is_empty());
        assert_eq!(std::fs::read(&path)?, source_bytes);
        assert_eq!(std::fs::read(&sidecar)?, sidecar_bytes);
        restarted.retained("fixture", started + TTL_SECONDS - 0.01)?;
        for time in [started + TTL_SECONDS, started + TTL_SECONDS + 1.0] {
            assert_eq!(
                error_code(
                    &ProductStore(root)
                        .retained("fixture", time)
                        .expect_err("Expired candidate")
                ),
                Some("result_expired")
            );
            assert!(!sidecar.exists(), "Expiry recreated a result sidecar");
            assert_eq!(std::fs::read(&path)?, source_bytes);
        }
        let bounded_root = root.join("exact-limit");
        let bounded = budgeted_candidate(started, MAX_ARTIFACT_BYTES, true)?;
        write(
            &bounded_root.join("product-workflow-runs/fixture.json"),
            &bounded,
        )?;
        let bounded_result = ProductStore(&bounded_root).retained("fixture", now)?;
        assert_eq!(
            serde_json::to_vec(&bounded_result["artifacts"])?.len(),
            MAX_ARTIFACT_BYTES
        );
        assert_eq!(bounded_result["artifacts"], normalized(&bounded));
        temporary.cleanup()
    }

    #[test]
    fn legacy_candidate_partial_and_truncated_results_preserve_known_evidence() -> io::Result<()> {
        let temporary = crate::common::TempDirectory::new("workflow-candidate-partial")?;
        let now = crate::native_entry::now()?;
        for (status, step_outcome, run_outcome) in [
            ("failed", "failed", "partial"),
            ("invalid_selector", "failed", "partial"),
            ("unavailable", "failed", "partial"),
            ("cancelled", "cancelled", "cancelled"),
            ("outcome_unknown", "outcome_unknown", "outcome_unknown"),
        ] {
            let root = temporary.path().join(status);
            let mut document = candidate(now - 60.0)?;
            document["outcome"] = json!(run_outcome);
            document["cancelled"] = json!(status == "cancelled");
            document["per_profile_results"][0]["outcome"] = json!(run_outcome);
            document["per_profile_results"][0]["steps"][0]["truncated"] = json!(true);
            document["artifacts"][0]["result"]["rows"] = json!([["selected-one"]]);
            document["artifacts"][0]["result"]["truncated"] = json!(true);
            document["artifacts"][0]["result"]["warnings"] = json!([TRUNCATION_WARNING]);
            let mut failure = document["artifacts"][0].clone();
            failure["step"] = json!(2);
            failure["result"]["status"] = json!(status);
            failure["result"]["job_id"] = json!("failed-step");
            failure["result"]["rows"] = json!([]);
            failure["result"]["truncated"] = json!(false);
            failure["result"]["warnings"] = json!(["Original typed failure warning"]);
            document["artifacts"]
                .as_array_mut()
                .expect("Artifacts")
                .push(failure);
            document["per_profile_results"][0]["steps"].as_array_mut().expect("Steps").push(json!({
                "step":2,"outcome":step_outcome,"status":status,"matches":0,"truncated":false,"artifact_index":1
            }));
            write(&root.join("product-workflow-runs/fixture.json"), &document)?;
            let retained = ProductStore(&root).retained("fixture", now)?;
            assert_eq!(retained["artifacts"], normalized(&document), "{status}");
            assert_eq!(retained["steps"][0]["steps"][0]["matches"], 2);
            assert_eq!(retained["steps"][0]["steps"][1]["status"], status);
            assert_eq!(retained["steps"][0]["steps"][1]["artifact_index"], 1);
            let history = ProductStore(&root).runs()?;
            assert!(history[0].artifacts.is_empty());
            assert_eq!(serde_json::to_value(history[0].outcome)?, run_outcome);
        }
        temporary.cleanup()
    }

    #[test]
    fn legacy_candidate_expiry_and_interrupted_copy_preserve_original_deadline() -> io::Result<()> {
        let temporary = crate::common::TempDirectory::new("workflow-candidate-recovery")?;
        let now = crate::native_entry::now()?;
        for (name, started, copied) in [
            ("live-copy", now - 60.0, true),
            ("expired", now - TTL_SECONDS - 60.0, false),
            ("expired-copy", now - TTL_SECONDS - 60.0, true),
        ] {
            let root = temporary.path().join(name);
            let path = root.join("product-workflow-runs/fixture.json");
            let sidecar = root.join("product-workflow-results/fixture.json");
            let document = candidate(started)?;
            write(&path, &document)?;
            if copied {
                write(&sidecar, &normalized(&document))?;
            }
            let previous_copy = copied.then(|| std::fs::read(&sidecar)).transpose()?;
            let history = ProductStore(&root).runs()?;
            assert!(history[0].artifacts.is_empty(), "{name}");
            assert_eq!(history[0].result_expires_at, Some(started + TTL_SECONDS));
            let saved: Value = read(&path)?;
            assert_eq!(saved["artifacts"], json!([]));
            if started + TTL_SECONDS <= now {
                assert!(!sidecar.exists(), "{name}");
                for time in [now, now + TTL_SECONDS] {
                    assert_eq!(
                        error_code(
                            &ProductStore(&root)
                                .retained("fixture", time)
                                .expect_err("Expired legacy result")
                        ),
                        Some("result_expired")
                    );
                }
                assert!(!sidecar.exists());
            } else {
                assert_eq!(
                    std::fs::read(&sidecar)?,
                    previous_copy.expect("Existing copy")
                );
                assert_eq!(
                    ProductStore(&root).retained("fixture", now)?["artifacts"],
                    normalized(&document)
                );
            }
        }
        temporary.cleanup()
    }

    #[test]
    fn legacy_candidate_refusals_hide_content_without_destroying_evidence() -> io::Result<()> {
        let temporary = crate::common::TempDirectory::new("workflow-candidate-refusals")?;
        let now = crate::native_entry::now()?;
        for damage in [
            "no-consent",
            "missing-consent",
            "running",
            "negative-start",
            "future-start",
            "invalid-finish",
            "unknown-run-field",
            "unknown-profile-field",
            "unknown-step-field",
            "unknown-artifact-field",
            "unknown-result-field",
            "malformed-rows",
            "wrong-schema",
            "wrong-profile",
            "wrong-step",
            "wrong-index",
            "duplicate-profile",
            "oversize",
            "normalization-overflow",
        ] {
            let root = temporary.path().join(damage);
            let path = root.join("product-workflow-runs/fixture.json");
            let sidecar = root.join("product-workflow-results/fixture.json");
            let mut document = candidate(now - 60.0)?;
            match damage {
                "no-consent" => document["retain_results"] = json!(false),
                "missing-consent" => {
                    document
                        .as_object_mut()
                        .expect("Run object")
                        .remove("retain_results");
                }
                "running" => {
                    document["status"] = json!("running");
                    document["started_at"] = json!(now);
                }
                "negative-start" => document["started_at"] = json!(-1.0),
                "future-start" => {
                    document["started_at"] = json!(now + TTL_SECONDS);
                    document["finished_at"] = json!(now + TTL_SECONDS + 1.0);
                }
                "invalid-finish" => document["finished_at"] = json!(now - 120.0),
                "unknown-run-field" => document["unrecognized"] = json!("preserve-me"),
                "unknown-profile-field" => {
                    document["per_profile_results"][0]["unrecognized"] = json!(true)
                }
                "unknown-step-field" => {
                    document["per_profile_results"][0]["steps"][0]["unrecognized"] = json!(true)
                }
                "unknown-artifact-field" => document["artifacts"][0]["unrecognized"] = json!(true),
                "unknown-result-field" => {
                    document["artifacts"][0]["result"]["unrecognized"] = json!(true)
                }
                "malformed-rows" => document["artifacts"][0]["result"]["rows"] = json!([[7]]),
                "wrong-schema" => document["artifacts"][0]["result"]["schema_version"] = json!(2),
                "wrong-profile" => document["artifacts"][0]["profile_id"] = json!("other-profile"),
                "wrong-step" => document["artifacts"][0]["step"] = json!(0),
                "wrong-index" => {
                    document["per_profile_results"][0]["steps"][0]["artifact_index"] = json!(1)
                }
                "duplicate-profile" => {
                    let row = document["per_profile_results"][0].clone();
                    document["per_profile_results"]
                        .as_array_mut()
                        .expect("Profiles")
                        .push(row);
                }
                "oversize" => {
                    document = budgeted_candidate(now - 60.0, MAX_ARTIFACT_BYTES + 1, false)?;
                }
                "normalization-overflow" => {
                    document = budgeted_candidate(now - 60.0, MAX_ARTIFACT_BYTES, false)?;
                    assert_eq!(
                        serde_json::to_vec(&document["artifacts"])?.len(),
                        MAX_ARTIFACT_BYTES
                    );
                    assert!(serde_json::to_vec(&normalized(&document))?.len() > MAX_ARTIFACT_BYTES);
                }
                _ => unreachable!(),
            }
            write(&path, &document)?;
            let original = std::fs::read(&path)?;
            let store = ProductStore(&root);
            assert!(
                store.runs()?[0].artifacts.is_empty(),
                "History exposed {damage}"
            );
            assert_eq!(
                error_code(
                    &store
                        .retained("fixture", now)
                        .expect_err("Unsupported legacy result")
                ),
                Some("result_unavailable"),
                "{damage}"
            );
            assert_eq!(std::fs::read(&path)?, original, "Changed {damage} evidence");
            assert!(!sidecar.exists(), "Persisted {damage}");
        }
        temporary.cleanup()
    }

    #[test]
    fn legacy_candidate_conflicting_sidecars_are_never_overwritten_or_deleted() -> io::Result<()> {
        let temporary = crate::common::TempDirectory::new("workflow-candidate-conflict")?;
        let now = crate::native_entry::now()?;
        for damage in ["different", "malformed", "directory", "expired-different"] {
            let root = temporary.path().join(damage);
            let path = root.join("product-workflow-runs/fixture.json");
            let sidecar = root.join("product-workflow-results/fixture.json");
            let started = if damage == "expired-different" {
                now - TTL_SECONDS - 60.0
            } else {
                now - 60.0
            };
            write(&path, &candidate(started)?)?;
            std::fs::create_dir_all(sidecar.parent().expect("Sidecar parent"))?;
            if damage == "directory" {
                std::fs::create_dir(&sidecar)?;
            } else {
                std::fs::write(
                    &sidecar,
                    if damage == "malformed" {
                        b"[broken".as_slice()
                    } else {
                        b"[{\"unrelated\":true}]".as_slice()
                    },
                )?;
            }
            let source = std::fs::read(&path)?;
            let original_sidecar = (damage != "directory")
                .then(|| std::fs::read(&sidecar))
                .transpose()?;
            let store = ProductStore(&root);
            assert!(store.runs()?[0].artifacts.is_empty(), "{damage}");
            assert!(store.cancel("fixture")?.artifacts.is_empty(), "{damage}");
            assert_eq!(
                error_code(
                    &store
                        .retained("fixture", now)
                        .expect_err("Conflicting sidecar")
                ),
                Some("result_unavailable"),
                "{damage}"
            );
            assert_eq!(std::fs::read(&path)?, source, "Replaced {damage} source");
            if let Some(bytes) = original_sidecar {
                assert_eq!(std::fs::read(&sidecar)?, bytes, "Replaced {damage} sidecar");
            } else {
                assert!(sidecar.is_dir());
            }
        }
        temporary.cleanup()
    }

    #[test]
    fn selected_rows_are_available_without_implicit_persistence() -> io::Result<()> {
        let temporary = crate::common::TempDirectory::new("workflow-selected-results")?;
        let mut run = run();
        let step = ProductStep {
            origin: "https://example.org".into(),
            selector: "p::text".into(),
        };
        let (position, truncated) =
            append(&mut run, "profile", 1, &step, result("chosen-text".into()))?;
        assert_eq!(position, Some(0));
        assert!(!truncated);
        assert_eq!(run.artifacts[0]["result"]["rows"], json!([["chosen-text"]]));
        let path = temporary.path().join("product-workflow-runs/fixture.json");
        let result_path = temporary
            .path()
            .join("product-workflow-results/fixture.json");
        persist(&path, &result_path, &run)?;
        assert!(!std::fs::read_to_string(&path)?.contains("chosen-text"));
        run.retain_results = true;
        run.result_expires_at = Some(100.0);
        run.status = super::super::RunStatus::Completed;
        persist(&path, &result_path, &run)?;
        assert!(!std::fs::read_to_string(&path)?.contains("chosen-text"));
        let store = ProductStore(temporary.path());
        assert_eq!(
            store.retained("fixture", 99.0)?["artifacts"][0]["result"]["rows"],
            json!([["chosen-text"]])
        );
        assert_eq!(store.export_retained("fixture", "csv", 99.0)?["count"], 1);
        assert_eq!(
            error_code(
                &store
                    .retained("fixture", 100.0)
                    .expect_err("Expired result")
            ),
            Some("result_expired")
        );
        assert!(!result_path.exists());
        temporary.cleanup()
    }

    #[test]
    fn escaped_unicode_and_multiple_results_obey_the_serialized_budget() -> io::Result<()> {
        let mut run = run();
        let step = ProductStep {
            origin: "https://example.org".into(),
            selector: "p::text".into(),
        };
        let mut observed_truncation = false;
        for index in 1..=64 {
            let (_, truncated) = append(
                &mut run,
                "profile",
                index,
                &step,
                result("\u{0001}🙂ع\"".repeat(4000)),
            )?;
            observed_truncation |= truncated;
            assert!(serde_json::to_vec(&run.artifacts)?.len() <= MAX_ARTIFACT_BYTES);
        }
        assert!(observed_truncation);
        assert!(!run.artifacts.is_empty());
        assert_eq!(run.artifacts[0]["result"]["status"], "succeeded");
        assert!(
            run.artifacts
                .iter()
                .any(|artifact| artifact["result"]["truncated"] == true)
        );
        Ok(())
    }
}
