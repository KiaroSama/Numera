//! Recognize only the completed, consented inline-result format from PR135.
use super::{MAX_ARTIFACT_BYTES, TRUNCATION_WARNING, TTL_SECONDS};
use crate::{
    browser::workflows::{
        MAX_PROFILES, MAX_STEPS, WorkflowOutcome,
        product::{ProductStepResult, ProductWorkflowRun, RunStatus},
        workflow_id,
    },
    integrations::worker_protocol::{ExtractResult, ExtractStatus, SCHEMA_VERSION, parse_origin},
    storage::paths::safe_id,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const MAX_LEGACY_MATCHES: usize = 200;
const MAX_LEGACY_SELECTED_BYTES: usize = 32 * 1024;
const MAX_LEGACY_WARNINGS: usize = 4;
const MAX_LEGACY_WARNING_BYTES: usize = 128;
pub(super) const RECOVERY_SECONDS: f64 = 80.0;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Artifact {
    profile_id: String,
    step: usize,
    origin: String,
    selector: String,
    result: ExtractResult,
}

fn known_fields(value: &Value, fields: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|object| object.keys().all(|key| fields.contains(&key.as_str())))
}

fn outcome(status: ExtractStatus) -> WorkflowOutcome {
    match status {
        ExtractStatus::Succeeded => WorkflowOutcome::Succeeded,
        ExtractStatus::Cancelled => WorkflowOutcome::Cancelled,
        ExtractStatus::OutcomeUnknown => WorkflowOutcome::OutcomeUnknown,
        _ => WorkflowOutcome::Failed,
    }
}

pub(super) fn normalize(
    document: &Value,
    run: &ProductWorkflowRun,
    now: f64,
) -> Option<(f64, Vec<Value>)> {
    let expires = run.started_at + TTL_SECONDS;
    if run.status != RunStatus::Completed
        || document["retain_results"] != true
        || run.result_expires_at.is_some()
        || run.outcome.is_none()
        || run.workflow_revision == 0
        || workflow_id(&run.workflow_id).is_err()
        || !now.is_finite()
        || !run.started_at.is_finite()
        || run.started_at < 0.0
        || run.started_at > now
        || !expires.is_finite()
        || expires <= run.started_at
        || !run.finished_at.is_some_and(|finished| {
            finished.is_finite() && finished >= run.started_at && finished <= now
        })
        || run.artifacts.is_empty()
        || serde_json::to_vec(&run.artifacts).ok()?.len() > MAX_ARTIFACT_BYTES
        || !(1..=MAX_PROFILES).contains(&run.per_profile_results.len())
        || !known_fields(
            document,
            &[
                "run_id",
                "workflow_id",
                "workflow_revision",
                "mode",
                "retain_results",
                "status",
                "outcome",
                "started_at",
                "finished_at",
                "cancelled",
                "per_profile_results",
                "artifacts",
                "result_expires_at",
            ],
        )
    {
        return None;
    }
    // The prior reader recovered checkpoints after its 50-second budget and 30-second grace.
    let recovered_checkpoint = run.outcome == Some(WorkflowOutcome::OutcomeUnknown)
        && run.finished_at? - run.started_at > RECOVERY_SECONDS;
    let mut profiles = BTreeSet::new();
    let mut bindings: Vec<Option<(&str, &ProductStepResult)>> = vec![None; run.artifacts.len()];
    for (profile, source) in run
        .per_profile_results
        .iter()
        .zip(document["per_profile_results"].as_array()?)
    {
        if safe_id(&profile.profile_id).is_err()
            || !profiles.insert(profile.profile_id.as_str())
            || profile.steps.len() > MAX_STEPS
            || !known_fields(source, &["profile_id", "outcome", "steps"])
        {
            return None;
        }
        if profile.steps.is_empty() {
            if !matches!(
                profile.outcome,
                WorkflowOutcome::Failed | WorkflowOutcome::Cancelled
            ) {
                return None;
            }
        } else if profile.outcome
            != WorkflowOutcome::aggregate(profile.steps.iter().map(|step| step.outcome))
        {
            return None;
        }
        if profile.outcome == WorkflowOutcome::Cancelled && !run.cancelled && !recovered_checkpoint
        {
            return None;
        }
        for (index, (step, source)) in profile
            .steps
            .iter()
            .zip(source["steps"].as_array()?)
            .enumerate()
        {
            if step.step != index + 1
                || step.outcome != outcome(step.status)
                || (index + 1 < profile.steps.len() && step.outcome != WorkflowOutcome::Succeeded)
                || step.matches > MAX_LEGACY_MATCHES
                || (step.status != ExtractStatus::Succeeded && step.matches != 0)
                || (step.status == ExtractStatus::Succeeded
                    && step.artifact_index.is_none()
                    && !step.truncated)
                || !known_fields(
                    source,
                    &[
                        "step",
                        "outcome",
                        "status",
                        "matches",
                        "truncated",
                        "artifact_index",
                    ],
                )
            {
                return None;
            }
            if let Some(index) = step.artifact_index {
                let binding = bindings.get_mut(index)?;
                if binding.is_some() {
                    return None;
                }
                *binding = Some((&profile.profile_id, step));
            }
        }
    }
    let mut expected = WorkflowOutcome::aggregate(
        run.per_profile_results
            .iter()
            .map(|profile| profile.outcome),
    );
    if run.cancelled && expected != WorkflowOutcome::OutcomeUnknown {
        expected = WorkflowOutcome::Cancelled;
    }
    if !recovered_checkpoint && run.outcome != Some(expected) {
        return None;
    }
    let mut artifacts = run.artifacts.clone();
    for (value, binding) in artifacts.iter_mut().zip(bindings) {
        let (profile, step) = binding?;
        if !known_fields(
            &value["result"],
            &[
                "schema_version",
                "job_id",
                "status",
                "rows",
                "warnings",
                "truncated",
                "runtime_version",
            ],
        ) {
            return None;
        }
        let artifact: Artifact = serde_json::from_value(value.clone()).ok()?;
        let matches: usize = artifact.result.rows.iter().map(Vec::len).sum();
        let selected_bytes: usize = artifact.result.rows.iter().flatten().map(String::len).sum();
        if artifact.profile_id != profile
            || artifact.step != step.step
            || artifact.result.schema_version != SCHEMA_VERSION
            || safe_id(&artifact.result.job_id).is_err()
            || artifact.result.status != step.status
            || artifact.result.truncated != step.truncated
            || (artifact.result.status == ExtractStatus::Succeeded
                && artifact.result.rows.len() != 1)
            || (artifact.result.status != ExtractStatus::Succeeded
                && !artifact.result.rows.is_empty())
            || artifact
                .result
                .rows
                .iter()
                .any(|row| row.len() > MAX_LEGACY_MATCHES)
            || selected_bytes > MAX_LEGACY_SELECTED_BYTES
            || artifact.result.warnings.len() > MAX_LEGACY_WARNINGS
            || artifact
                .result
                .warnings
                .iter()
                .any(|warning| warning.len() > MAX_LEGACY_WARNING_BYTES)
            || matches > step.matches
            || (!step.truncated && matches != step.matches)
            || (matches < step.matches
                && !artifact
                    .result
                    .warnings
                    .iter()
                    .any(|warning| warning == TRUNCATION_WARNING))
            || parse_origin(&artifact.origin).is_err()
            || artifact.selector.trim().is_empty()
            || artifact.selector.len() > 512
            || artifact.selector.contains('\0')
        {
            return None;
        }
        value["step_index"] = json!(artifact.step);
    }
    (serde_json::to_vec(&artifacts).ok()?.len() <= MAX_ARTIFACT_BYTES)
        .then_some((expires, artifacts))
}
