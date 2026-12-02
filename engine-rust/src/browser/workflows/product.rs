//! Persist authorized extraction definitions and explicitly retained selected results.
//! Raw page HTML never enters workflow history.
use super::{BUDGET, MAX_DOCUMENT, MAX_STEPS, WorkflowOutcome, profile_ids, workflow_id};
use crate::{
    browser::automation::{Automation, invalid},
    integrations::{
        self, scrapling,
        worker_protocol::{ExtractRequest, ExtractStatus, Failure, SCHEMA_VERSION, parse_origin},
    },
    storage::{atomic, locks::DataLock, repo::RepoError},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[path = "product_results.rs"]
mod results;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Extract,
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProductWorkflowDefinition {
    pub id: String,
    pub name: String,
    pub schema_version: u8,
    pub revision: u64,
    pub mode: Mode,
    #[serde(default)]
    pub retain_results: bool,
    pub profile_ids: Vec<String>,
    pub origins: Vec<String>,
    pub steps: Vec<ProductStep>,
}

#[derive(Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProductStep {
    pub origin: String,
    pub selector: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    Completed,
}

#[derive(Deserialize, Serialize)]
pub struct ProductWorkflowRun {
    pub run_id: String,
    pub workflow_id: String,
    pub workflow_revision: u64,
    pub mode: Mode,
    #[serde(default)]
    pub retain_results: bool,
    pub status: RunStatus,
    pub outcome: Option<WorkflowOutcome>,
    pub started_at: f64,
    pub finished_at: Option<f64>,
    pub cancelled: bool,
    pub per_profile_results: Vec<ProductProfileResult>,
    #[serde(default)]
    pub artifacts: Vec<Value>,
    #[serde(default)]
    pub failure_code: Option<Failure>,
    #[serde(default)]
    pub result_expires_at: Option<f64>,
}

#[derive(Deserialize, Serialize)]
pub struct ProductProfileResult {
    pub profile_id: String,
    pub outcome: WorkflowOutcome,
    pub steps: Vec<ProductStepResult>,
    #[serde(default)]
    pub failure_code: Option<Failure>,
}

#[derive(Deserialize, Serialize)]
pub struct ProductStepResult {
    pub step: usize,
    pub outcome: WorkflowOutcome,
    pub status: ExtractStatus,
    pub matches: usize,
    pub truncated: bool,
    #[serde(default)]
    pub artifact_index: Option<usize>,
    #[serde(default)]
    pub failure_code: Option<Failure>,
}

pub(crate) use results::error_code as result_error_code;

pub struct ProductStore<'a>(pub &'a Path);
impl ProductStore<'_> {
    fn path(&self, directory: &str, id: &str) -> io::Result<PathBuf> {
        Ok(self
            .0
            .join(directory)
            .join(format!("{}.json", workflow_id(id)?)))
    }
    fn definition_path(&self, id: &str) -> io::Result<PathBuf> {
        self.path("product-workflows", id)
    }
    fn run_path(&self, id: &str) -> io::Result<PathBuf> {
        self.path("product-workflow-runs", id)
    }
    pub(super) fn definitions_lock(&self) -> io::Result<DataLock> {
        DataLock::for_file(&self.0.join("workflows-definition-store"))
    }

    pub fn save(&self, definition: &ProductWorkflowDefinition) -> io::Result<()> {
        let lock = self.definitions_lock()?;
        let _guard = lock.acquire(Duration::from_secs(2))?;
        if self
            .0
            .join("workflows")
            .join(format!("{}.json", workflow_id(&definition.id)?))
            .exists()
        {
            return Err(invalid("A QA workflow already uses this ID"));
        }
        definition.validate()?;
        let previous = match self.load(&definition.id) {
            Ok(previous) => previous.revision,
            Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error),
        };
        if previous.checked_add(1) != Some(definition.revision) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Workflow revision does not follow the saved revision",
            ));
        }
        write(&self.definition_path(&definition.id)?, definition)
    }

    pub fn load(&self, id: &str) -> io::Result<ProductWorkflowDefinition> {
        let definition: ProductWorkflowDefinition = read(&self.definition_path(id)?)?;
        if definition.id != id {
            return Err(invalid("Workflow ID does not match its file"));
        }
        definition.validate()?;
        Ok(definition)
    }

    pub(crate) fn definitions(&self) -> io::Result<Vec<Value>> {
        list(&self.0.join("product-workflows"))?
            .into_iter()
            .map(|id| Ok(serde_json::to_value(self.load(&id)?)?))
            .collect()
    }

    pub fn begin(
        &self,
        definition: &ProductWorkflowDefinition,
        now: f64,
    ) -> io::Result<ProductWorkflowRun> {
        let lock = self.definitions_lock()?;
        let _guard = lock.acquire_configured()?;
        if &self.load(&definition.id)? != definition {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Workflow definition changed before run admission; reload it and try again",
            ));
        }
        let run = ProductWorkflowRun {
            run_id: integrations::id()?,
            workflow_id: definition.id.clone(),
            workflow_revision: definition.revision,
            mode: Mode::Extract,
            retain_results: definition.retain_results,
            status: RunStatus::Running,
            outcome: None,
            started_at: now,
            finished_at: None,
            cancelled: false,
            per_profile_results: vec![],
            artifacts: vec![],
            failure_code: None,
            result_expires_at: definition
                .retain_results
                .then_some(now + results::TTL_SECONDS),
        };
        let path = self.run_path(&run.run_id)?;
        write(&path, &run)?;
        Ok(run)
    }

    pub fn runs(&self) -> io::Result<Vec<ProductWorkflowRun>> {
        let mut runs: Vec<_> = list(&self.0.join("product-workflow-runs"))?
            .into_iter()
            .map(|id| self.load_run(&id).map(results::summary))
            .collect::<io::Result<_>>()?;
        runs.sort_by(|a, b| b.started_at.total_cmp(&a.started_at));
        Ok(runs)
    }

    pub(super) fn load_run(&self, id: &str) -> io::Result<ProductWorkflowRun> {
        self.load_run_at(id, crate::native_entry::now()?)
    }

    fn load_run_at(&self, id: &str, now: f64) -> io::Result<ProductWorkflowRun> {
        let path = self.run_path(id)?;
        let mut run: ProductWorkflowRun = read(&path)?;
        if run.run_id != id {
            return Err(invalid("Run identifier does not match its file"));
        }
        if !run.artifacts.is_empty() {
            let lock = DataLock::for_file(&path)?;
            let _guard = lock.acquire(Duration::from_secs(2))?;
            let document: Value = read(&path)?;
            run = serde_json::from_value(document.clone())?;
            if run.run_id != id {
                return Err(invalid("Run identifier does not match its file"));
            }
            let retained = self.path("product-workflow-results", id)?;
            results::migrate(&path, &retained, document, &mut run, now)?;
            return Ok(run);
        }
        if run.status == RunStatus::Running && now - run.started_at > BUDGET.as_secs_f64() + 30.0 {
            let lock = DataLock::for_file(&path)?;
            if let Ok(_guard) = lock.acquire(Duration::ZERO) {
                run = read(&path)?;
                if run.status == RunStatus::Running {
                    run.status = RunStatus::Completed;
                    run.outcome = Some(WorkflowOutcome::OutcomeUnknown);
                    run.finished_at = Some(now);
                    write(&path, &run)?;
                }
            }
        }
        Ok(run)
    }

    pub fn cancel(&self, id: &str) -> io::Result<ProductWorkflowRun> {
        let path = self.run_path(id)?;
        let lock = DataLock::for_file(&path)?;
        let _guard = lock.acquire(Duration::from_secs(2))?;
        let mut run = self.load_run(id)?;
        if run.status == RunStatus::Running {
            run.cancelled = true;
            let mut document: Value = read(&path)?;
            document["cancelled"] = json!(true);
            write(&path, &document)?;
        }
        Ok(results::summary(run))
    }

    pub(crate) fn execute(
        &self,
        browser: &Automation<'_>,
        definition: &ProductWorkflowDefinition,
        ids: &[String],
        page_bindings: &BTreeMap<String, String>,
        mut run: ProductWorkflowRun,
        mut interrupt: impl FnMut() -> bool,
    ) -> Result<ProductWorkflowRun, RepoError> {
        let path = self.run_path(&run.run_id)?;
        let retained = self
            .0
            .join("product-workflow-results")
            .join(format!("{}.json", run.run_id));
        let end = Instant::now() + BUDGET;
        let mut cancelled = || {
            interrupt()
                || read::<ProductWorkflowRun>(&path).map_or(true, |run| {
                    run.cancelled || run.status != RunStatus::Running
                })
        };
        for profile in ids {
            let mut row = ProductProfileResult {
                profile_id: profile.clone(),
                outcome: WorkflowOutcome::Failed,
                steps: vec![],
                failure_code: None,
            };
            if cancelled() {
                row.outcome = WorkflowOutcome::Cancelled;
            } else {
                // The same profile cannot have two extraction workflows in flight across transports.
                let admission =
                    DataLock::for_file(&self.0.join("product-workflow-admission").join(profile))?;
                let guard = admission.acquire(Duration::ZERO);
                if let Ok(_guard) = guard {
                    for (index, step) in definition.steps.iter().enumerate() {
                        let deadline_ms = u64::try_from(
                            end.saturating_duration_since(Instant::now()).as_millis(),
                        )
                        .unwrap_or(u64::MAX)
                        .min(10_000);
                        let extracted = if deadline_ms == 0 {
                            Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "Workflow deadline expired",
                            )
                            .into())
                        } else {
                            let input: ExtractRequest = serde_json::from_value(json!({"profile_id":profile,"origin":step.origin,"selector":step.selector,"page_ref":page_bindings.get(profile),"deadline_ms":deadline_ms})).map_err(io::Error::other)?;
                            scrapling::extract(self.0, browser, input, &mut cancelled)
                        };
                        let (status, matches, truncated, artifact_index, failure_code) =
                            match extracted {
                                Ok(extracted) => {
                                    let status = extracted.status;
                                    let failure_code = extracted.failure_code;
                                    let matches = extracted.rows.iter().map(Vec::len).sum();
                                    let (artifact_index, truncated) = results::append(
                                        &mut run,
                                        profile,
                                        index + 1,
                                        step,
                                        extracted,
                                    )?;
                                    (status, matches, truncated, artifact_index, failure_code)
                                }
                                Err(RepoError::Io(error)) => (
                                    match WorkflowOutcome::io(&error) {
                                        WorkflowOutcome::Cancelled => ExtractStatus::Cancelled,
                                        WorkflowOutcome::OutcomeUnknown => {
                                            ExtractStatus::OutcomeUnknown
                                        }
                                        _ => ExtractStatus::Failed,
                                    },
                                    0,
                                    false,
                                    None,
                                    Some(Failure::from_io(&error)),
                                ),
                                Err(_) => (
                                    ExtractStatus::Failed,
                                    0,
                                    false,
                                    None,
                                    Some(Failure::RuntimeInvalid),
                                ),
                            };
                        let outcome = match status {
                            ExtractStatus::Succeeded => WorkflowOutcome::Succeeded,
                            ExtractStatus::Cancelled => WorkflowOutcome::Cancelled,
                            ExtractStatus::OutcomeUnknown => WorkflowOutcome::OutcomeUnknown,
                            _ => WorkflowOutcome::Failed,
                        };
                        row.steps.push(ProductStepResult {
                            step: index + 1,
                            outcome,
                            status,
                            matches,
                            truncated,
                            artifact_index,
                            failure_code,
                        });
                        row.failure_code = failure_code;
                        if outcome != WorkflowOutcome::Succeeded {
                            break;
                        }
                    }
                    row.outcome =
                        WorkflowOutcome::aggregate(row.steps.iter().map(|step| step.outcome));
                } else {
                    row.failure_code = Some(Failure::ProfileBusy);
                }
            }
            run.failure_code = run.failure_code.or(row.failure_code);
            run.per_profile_results.push(row);
            // Preserve settled profile results before admitting another profile. A
            // concurrent cancellation remains authoritative at every checkpoint.
            let lock = DataLock::for_file(&path)?;
            let _guard = lock.acquire(Duration::from_secs(2))?;
            let saved: ProductWorkflowRun = read(&path)?;
            if saved.status == RunStatus::Completed {
                return Ok(saved);
            }
            run.cancelled |= saved.cancelled;
            results::persist(&path, &retained, &run)?;
        }
        let finished = crate::native_entry::now()?;
        let lock = DataLock::for_file(&path)?;
        let _guard = lock.acquire(Duration::from_secs(2))?;
        let saved: ProductWorkflowRun = read(&path)?;
        if saved.status == RunStatus::Completed {
            return Ok(saved);
        }
        run.cancelled = saved.cancelled
            || run
                .per_profile_results
                .iter()
                .any(|row| row.outcome == WorkflowOutcome::Cancelled);
        let mut outcome =
            WorkflowOutcome::aggregate(run.per_profile_results.iter().map(|row| row.outcome));
        if run.cancelled && outcome != WorkflowOutcome::OutcomeUnknown {
            outcome = WorkflowOutcome::Cancelled;
        }
        if outcome == WorkflowOutcome::Failed
            && run
                .per_profile_results
                .iter()
                .flat_map(|row| &row.steps)
                .any(|step| step.outcome == WorkflowOutcome::Succeeded)
        {
            outcome = WorkflowOutcome::Partial;
        }
        run.outcome = Some(outcome);
        run.status = RunStatus::Completed;
        run.finished_at = Some(finished);
        results::persist(&path, &retained, &run)?;
        Ok(run)
    }
}

impl ProductWorkflowDefinition {
    fn validate(&self) -> io::Result<()> {
        workflow_id(&self.id)?;
        profile_ids(&self.profile_ids)?;
        if self.schema_version != SCHEMA_VERSION
            || self.revision == 0
            || self.name.trim().is_empty()
            || self.name.len() > 128
            || !(1..=MAX_STEPS).contains(&self.steps.len())
            || !(1..=MAX_STEPS).contains(&self.origins.len())
        {
            return Err(invalid(
                "Invalid extraction workflow schema version, revision, name or step count",
            ));
        }
        let origins = self
            .origins
            .iter()
            .map(|origin| parse_origin(origin).map(|value| value.origin().ascii_serialization()))
            .collect::<io::Result<BTreeSet<_>>>()?;
        for step in &self.steps {
            if !origins.contains(&parse_origin(&step.origin)?.origin().ascii_serialization())
                || step.selector.trim().is_empty()
                || step.selector.len() > 512
                || step.selector.contains('\0')
            {
                return Err(invalid(
                    "Every extraction step must use an authorized origin and a bounded selector",
                ));
            }
        }
        Ok(())
    }

    pub fn profiles(&self, selection: &[String]) -> io::Result<Vec<String>> {
        if selection.is_empty() {
            return Ok(self.profile_ids.clone());
        }
        profile_ids(selection)?;
        if selection.iter().any(|id| !self.profile_ids.contains(id)) {
            return Err(invalid("Profile is outside this workflow's authorization"));
        }
        Ok(selection.to_vec())
    }
}

fn write(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() as u64 > MAX_DOCUMENT {
        return Err(invalid("Workflow document exceeds 128 KiB"));
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("Workflow path has no parent"))?;
    fs::create_dir_all(parent)?;
    atomic::write_bytes(path, &bytes)
}

pub(super) fn read<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
    if !path.symlink_metadata()?.file_type().is_file() {
        return Err(invalid("Workflow must be a regular file"));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_DOCUMENT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_DOCUMENT {
        return Err(invalid("Workflow document exceeds 128 KiB"));
    }
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

fn list(path: &Path) -> io::Result<Vec<String>> {
    let items = match fs::read_dir(path) {
        Ok(items) => items,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(error) => return Err(error),
    };
    let mut ids = vec![];
    for item in items {
        let item = item?;
        let path = item.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            ids.push(
                path.file_stem()
                    .and_then(|id| id.to_str())
                    .ok_or_else(|| invalid("Invalid workflow filename"))?
                    .to_owned(),
            );
        }
    }
    ids.sort_unstable();
    Ok(ids)
}
