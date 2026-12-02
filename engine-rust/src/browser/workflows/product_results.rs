//! Bound selected extraction results separately from raw HTML and diagnostics.
use super::{ProductStep, ProductWorkflowRun, write};
use crate::integrations::worker_protocol::ExtractResult;
use serde_json::json;
use std::{io, path::Path};

const MAX_ARTIFACT_BYTES: usize = 64 * 1024;
const TRUNCATION_WARNING: &str = "Workflow result preview reached its 64 KiB limit";

pub(super) fn append(
    run: &mut ProductWorkflowRun,
    profile: &str,
    index: usize,
    step: &ProductStep,
    mut result: ExtractResult,
) -> io::Result<(Option<usize>, bool)> {
    let used = serde_json::to_vec(&run.artifacts)?.len();
    let available = MAX_ARTIFACT_BYTES
        .saturating_sub(used)
        .saturating_sub(usize::from(!run.artifacts.is_empty()));
    loop {
        let artifact = json!({"profile_id":profile,"step":index,"origin":step.origin,"selector":step.selector,"result":result});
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

pub(super) fn persist(path: &Path, run: &ProductWorkflowRun) -> io::Result<()> {
    let mut document = serde_json::to_value(run)?;
    if !run.retain_results {
        document["artifacts"] = json!([]);
        if let Some(profiles) = document["per_profile_results"].as_array_mut() {
            for profile in profiles {
                if let Some(steps) = profile["steps"].as_array_mut() {
                    for step in steps {
                        step["artifact_index"] = serde_json::Value::Null;
                    }
                }
            }
        }
    }
    write(path, &document)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        browser::workflows::product::ProductStore, integrations::worker_protocol::ExtractStatus,
    };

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
            runtime_version: Some("0.5.1".into()),
        }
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
        persist(&path, &run)?;
        assert!(!std::fs::read_to_string(&path)?.contains("chosen-text"));
        run.retain_results = true;
        persist(&path, &run)?;
        assert_eq!(
            ProductStore(temporary.path()).runs()?[0].artifacts[0]["result"]["rows"],
            json!([["chosen-text"]])
        );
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
