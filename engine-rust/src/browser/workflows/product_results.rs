//! Bound selected extraction results separately from raw HTML and diagnostics.
use super::{ProductStep, ProductStore, ProductWorkflowRun, read, write};
use crate::integrations::worker_protocol::ExtractResult;
use serde_json::{Value, json};
use std::{io, path::Path};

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
        let run = self.load_run(id)?;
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
