//! Independent Scrapling runtime installation and atomic activation.
#[path = "scrapling_provenance.rs"]
mod provenance;

#[path = "scrapling_runtime_install.rs"]
mod install;

use super::worker_protocol::SCHEMA_VERSION;
use crate::storage::{archive_paths::Staging, atomic, locks::DataLock};
use install::{fetch, install, parser_check};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::Duration,
};

const VERSION: &str = "0.5.2";
const WHEEL: &str = "scrapling-0.5.2-py3-none-any.whl";
const SHA256: &str = "b5a6b5fb98d8c61e60af69ebc7d420dbffcd7c5ea94f2a81491333f57c6a6bda";
const METADATA: &str = "https://pypi.org/pypi/scrapling/json";

#[derive(Clone, Deserialize, Serialize)]
pub struct RuntimeEntry {
    pub version: String,
    pub generation: String,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct ScraplingManifest {
    pub schema_version: u8,
    pub installed_version: Option<String>,
    pub active_version: Option<String>,
    pub latest_upstream_version: Option<String>,
    pub known_good_version: Option<String>,
    pub last_checked_utc: Option<String>,
    pub progress: String,
    pub compatibility_reason: Option<String>,
    pub blocked_candidates: Vec<String>,
    #[serde(default)]
    pub prerequisite_failure: Option<String>,
    pub auto_update: bool,
    pub runtimes: Vec<RuntimeEntry>,
    active_generation: Option<String>,
    previous_generation: Option<String>,
}

impl Default for ScraplingManifest {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            installed_version: None,
            active_version: None,
            latest_upstream_version: None,
            known_good_version: None,
            last_checked_utc: None,
            progress: "idle".into(),
            compatibility_reason: Some("Scrapling is not installed".into()),
            blocked_candidates: vec![],
            prerequisite_failure: None,
            auto_update: false,
            runtimes: vec![],
            active_generation: None,
            previous_generation: None,
        }
    }
}

pub(super) struct Runtime {
    pub version: String,
    pub python: PathBuf,
    pub(super) generation: String,
    provenance: provenance::Provenance,
}

impl Runtime {
    pub(super) fn fetchers_available(&self) -> bool {
        self.provenance.fetchers_available
    }
}

fn directory(root: &Path) -> PathBuf {
    root.join("scrapling")
}
fn manifest_path(root: &Path) -> PathBuf {
    directory(root).join("manifest.json")
}
fn read(root: &Path) -> io::Result<ScraplingManifest> {
    read_manifest(&manifest_path(root))
}
fn read_manifest(path: &Path) -> io::Result<ScraplingManifest> {
    match path.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(ScraplingManifest::default());
        }
        Ok(meta) if meta.is_file() && meta.len() <= 64 * 1024 => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Scrapling manifest is not a bounded regular file",
            ));
        }
        Err(error) => return Err(error),
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(64 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    let manifest: ScraplingManifest = serde_json::from_slice(&bytes)?;
    if manifest.schema_version != SCHEMA_VERSION || bytes.len() > 64 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unsupported Scrapling manifest",
        ));
    }
    Ok(manifest)
}
fn save(root: &Path, manifest: &ScraplingManifest) -> io::Result<()> {
    atomic::write_json(&manifest_path(root), &serde_json::to_value(manifest)?)
}
fn lock(root: &Path) -> io::Result<DataLock> {
    fs::create_dir_all(directory(root))?;
    DataLock::for_file(&manifest_path(root))
}
fn disabled() -> bool {
    std::env::var("NUMERA_SCRAPLING_DISABLED").as_deref() == Ok("1")
}

pub(crate) fn status(root: &Path) -> io::Result<Value> {
    let state = read(root)?;
    let generation = state.active_generation.as_deref();
    let enabled = !disabled();
    let active = generation.map(|id| runtime(root, &state, id));
    let health = match &active {
        Some(Ok(_)) if enabled => "healthy",
        Some(_) => "broken",
        None => "missing",
    };
    let fetchers =
        enabled && matches!(&active, Some(Ok(runtime)) if runtime.provenance.fetchers_available);
    let mut result = serde_json::to_value(&state)?;
    if let Some(runtimes) = result["runtimes"].as_array_mut() {
        for runtime in runtimes {
            runtime["provenance"] = runtime["generation"]
                .as_str()
                .and_then(|generation| generation_directory(root, generation).ok())
                .map(|directory| provenance::status(&directory))
                .unwrap_or_else(|| json!({"state":"invalid"}));
        }
    }
    if result["progress"] == "installing" && lock(root)?.acquire(Duration::ZERO).is_ok() {
        result["progress"] = "interrupted".into();
    }
    if !enabled {
        result["compatibility_reason"] = "Scrapling is disabled".into();
    } else if health == "broken" && result["progress"] == "current" {
        result["progress"] = "available".into();
        result["compatibility_reason"] =
            "The active Scrapling runtime is broken; apply the reviewed version to repair it"
                .into();
    }
    result["enabled"] = enabled.into();
    result["available"] = (health == "healthy").into();
    result["health"] = health.into();
    result["version"] = VERSION.into();
    result["generation"] = json!(generation);
    result["provenance"] = result["runtimes"]
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|row| row["generation"].as_str() == generation)
        })
        .map(|row| row["provenance"].clone())
        .unwrap_or(Value::Null);
    result["capabilities"] = json!({"owned_html":true,"isolated_http":true,
        "cdp_attach_engines":["playwright","patchright","cloak"],
        "cdp_attach_disabled_engines":["camoufox"],"cdp_attach_runtime_ready":fetchers,
        "features":["base_href_links","skip_file_links","adaptive_selectors","xpath_scalars","executable_path_env"],
        "page_html":true,"firefox":"parser_only","cdp_attach":true,"http_isolated":true,
        "request_recording":false,"retention":false,"ad_blocking":false,"shares_browser_identity":false});
    Ok(result)
}

pub(crate) fn config(root: &Path, value: Option<bool>) -> io::Result<Value> {
    if let Some(value) = value {
        let lock = lock(root)?;
        let _guard = lock.acquire(Duration::from_secs(2))?;
        let mut manifest = read(root)?;
        manifest.auto_update = value;
        save(root, &manifest)?;
    }
    status(root)
}

pub(super) fn active(root: &Path) -> io::Result<Option<Runtime>> {
    if disabled() {
        return Ok(None);
    }
    let manifest = read(root)?;
    let Some(generation) = manifest.active_generation.as_deref() else {
        return Ok(None);
    };
    runtime(root, &manifest, generation).map(Some)
}

fn validate_generation_id(id: &str) -> io::Result<()> {
    let hex = |value: &str| {
        value.len() == 32
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    let valid = id.len() <= 64
        && if let Some(value) = id.strip_prefix("gen-") {
            hex(value)
        } else if let Some(value) = id.strip_prefix("runtime-") {
            if value.contains('.') {
                value.rsplit_once('-').is_some_and(|(version, suffix)| {
                    hex(suffix)
                        && version.split('.').count() == 3
                        && version.split('.').all(|part| {
                            !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())
                        })
                })
            } else {
                value.split('-').all(|part| {
                    !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_alphanumeric())
                })
            }
        } else {
            false
        };
    if valid {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid Scrapling generation ID",
        ))
    }
}

fn generation_directory(root: &Path, generation: &str) -> io::Result<PathBuf> {
    validate_generation_id(generation)?;
    let directory = directory(root);
    let path = directory.join(generation);
    if !path.symlink_metadata()?.is_dir()
        || path.canonicalize()? != directory.canonicalize()?.join(generation)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Scrapling generation is not a contained directory",
        ));
    }
    Ok(path)
}

fn runtime(root: &Path, manifest: &ScraplingManifest, generation: &str) -> io::Result<Runtime> {
    let path = generation_directory(root, generation)?;
    let item = manifest
        .runtimes
        .iter()
        .find(|item| item.generation == generation && item.version == VERSION)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Active Scrapling generation is not compatible",
            )
        })?;
    let python = interpreter(&path);
    let record = provenance::load(&path)?;
    provenance::verify_interpreter(&record, &python)?;
    Ok(Runtime {
        version: item.version.clone(),
        python,
        generation: generation.into(),
        provenance: record,
    })
}

pub(super) fn rollback(root: &Path, failed: &Runtime) -> io::Result<()> {
    let lock = lock(root)?;
    let _guard = lock.acquire(Duration::from_secs(2))?;
    let mut state = read(root)?;
    if state.active_generation.as_deref() != Some(&failed.generation) {
        return Ok(());
    }
    block(
        &mut state,
        "Active Scrapling runtime failed its startup or protocol check",
    );
    if let Some(previous) = state.previous_generation.as_deref()
        && previous != failed.generation
        && let Ok(runtime) = runtime(root, &state, previous)
    {
        state.active_generation = state.previous_generation.take();
        state.active_version = Some(runtime.version);
        state.known_good_version.clone_from(&state.active_version);
    } else {
        state.known_good_version = None;
    }
    state
        .runtimes
        .retain(|entry| entry.generation != failed.generation);
    save(root, &state)
}

fn block(state: &mut ScraplingManifest, reason: &str) {
    if !state
        .blocked_candidates
        .iter()
        .any(|version| version == VERSION)
    {
        state.blocked_candidates.push(VERSION.into());
    }
    state.progress = "failed".into();
    state.compatibility_reason = Some(reason.into());
    state.prerequisite_failure = None;
}

pub(crate) fn check(root: &Path) -> io::Result<Value> {
    let lock = lock(root)?;
    let _guard = lock.acquire(Duration::from_secs(2))?;
    let mut state = read(root)?;
    update_metadata(&mut state)?;
    save(root, &state)?;
    status(root)
}

fn update_metadata(state: &mut ScraplingManifest) -> io::Result<Option<reqwest::Url>> {
    update_metadata_with(state, fetch)
}

fn update_metadata_with(
    state: &mut ScraplingManifest,
    mut fetch: impl FnMut(&str, usize) -> io::Result<Vec<u8>>,
) -> io::Result<Option<reqwest::Url>> {
    state.last_checked_utc =
        Some(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
    process_metadata(state, fetch(METADATA, 4 * 1024 * 1024))
}

fn process_metadata(
    state: &mut ScraplingManifest,
    response: io::Result<Vec<u8>>,
) -> io::Result<Option<reqwest::Url>> {
    let body = match response
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).map_err(io::Error::other))
    {
        Ok(body) => body,
        Err(_) => {
            state.latest_upstream_version = None;
            state.progress = "unavailable".into();
            state.compatibility_reason =
                Some("Could not verify upstream Scrapling metadata".into());
            return Ok(None);
        }
    };
    let current = body["info"]["version"].as_str().filter(|version| {
        version.len() <= 32
            && version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".+-".contains(&b))
    });
    state.latest_upstream_version = current.map(str::to_owned);
    let candidate = candidate(&body);
    match candidate {
        Ok(_) if state.prerequisite_failure.is_some() => {
            state.progress = "failed".into();
            state
                .compatibility_reason
                .clone_from(&state.prerequisite_failure);
            Ok(None)
        }
        Ok(url)
            if !state
                .blocked_candidates
                .iter()
                .any(|version| version == VERSION) =>
        {
            state.progress = if state.active_version.as_deref() == Some(VERSION) {
                "current"
            } else {
                "available"
            }
            .into();
            state.compatibility_reason = None;
            Ok(Some(url))
        }
        Ok(_) => {
            state.progress = "blocked".into();
            state.compatibility_reason =
                Some("This Scrapling candidate previously failed validation".into());
            Ok(None)
        }
        Err(reason) => {
            state.progress = "incompatible".into();
            state.compatibility_reason = Some(reason.into());
            Ok(None)
        }
    }
}

fn candidate(body: &Value) -> Result<reqwest::Url, &'static str> {
    if body["info"]["name"] != "scrapling" || body["info"]["version"] != VERSION {
        return Err("The latest Scrapling release is not approved for this protocol");
    }
    let file = body["urls"]
        .as_array()
        .and_then(|files| files.iter().find(|file| file["filename"] == WHEEL))
        .filter(|file| file["yanked"] == false && file["digests"]["sha256"] == SHA256)
        .ok_or("The published Scrapling wheel does not match the pinned SHA-256")?;
    let url = file["url"]
        .as_str()
        .and_then(|s| reqwest::Url::parse(s).ok())
        .filter(|url| {
            url.scheme() == "https"
                && url.host_str() == Some("files.pythonhosted.org")
                && url.port().is_none()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()
                && url.path_segments().and_then(Iterator::last) == Some(WHEEL)
        })
        .ok_or("The published Scrapling wheel has an invalid origin")?;
    Ok(url)
}

pub(crate) fn apply(root: &Path, mut cancelled: impl FnMut() -> bool) -> io::Result<Value> {
    install_if(root, false, &mut cancelled)
}

pub(crate) fn auto_apply(root: &Path, cancelled: impl FnMut() -> bool) -> io::Result<()> {
    let manifest = read(root)?;
    let due = manifest
        .last_checked_utc
        .as_deref()
        .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
        .is_none_or(|time| chrono::Utc::now().signed_duration_since(time).num_hours() >= 24);
    if !disabled() && manifest.auto_update && due {
        install_if(root, true, cancelled)?;
    }
    Ok(())
}

fn install_if(root: &Path, automatic: bool, cancelled: impl FnMut() -> bool) -> io::Result<Value> {
    install_if_with(
        root,
        automatic,
        cancelled,
        fetch,
        |root, url, cancelled| install(root, url, cancelled),
        |runtime, cancelled| parser_check(runtime, cancelled),
    )
}

fn install_if_with(
    root: &Path,
    automatic: bool,
    mut cancelled: impl FnMut() -> bool,
    mut fetch: impl FnMut(&str, usize) -> io::Result<Vec<u8>>,
    install: impl FnOnce(
        &Path,
        &reqwest::Url,
        &mut dyn FnMut() -> bool,
    ) -> io::Result<(RuntimeEntry, Staging)>,
    mut parser_check: impl FnMut(&Runtime, &mut dyn FnMut() -> bool) -> io::Result<()>,
) -> io::Result<Value> {
    if disabled() {
        return status(root);
    }
    let lock = lock(root)?;
    let _guard = lock.acquire(Duration::ZERO).map_err(|error| {
        if error.kind() == io::ErrorKind::TimedOut {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "A Scrapling update is already running",
            )
        } else {
            error
        }
    })?;
    let mut manifest = read(root)?;
    if automatic && (!manifest.auto_update || manifest.prerequisite_failure.is_some()) {
        return status(root);
    }
    let repair = needs_install(root, &manifest);
    let retry_state = if !automatic && repair {
        // Old manifests cannot distinguish a bootstrap failure from an integrity block.
        // An explicit retry must still revalidate the reviewed wheel and runtime.
        let blocked = manifest.blocked_candidates.clone();
        let prerequisite = manifest.prerequisite_failure.take();
        manifest
            .blocked_candidates
            .retain(|version| version != VERSION);
        Some((blocked, prerequisite))
    } else {
        None
    };
    let mut candidate = update_metadata_with(&mut manifest, &mut fetch)?;
    if candidate.is_none()
        && repair
        && !automatic
        && manifest.progress == "incompatible"
        && manifest.latest_upstream_version.as_deref() != Some(VERSION)
    {
        // The latest release stays visible; repair can still use the reviewed wheel.
        let approved = format!("https://pypi.org/pypi/scrapling/{VERSION}/json");
        candidate = fetch(&approved, 4 * 1024 * 1024)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|body| self::candidate(&body).ok());
    }
    let Some(url) = candidate.filter(|_| repair) else {
        if let Some((blocked, prerequisite)) = retry_state {
            manifest.blocked_candidates = blocked;
            manifest.prerequisite_failure = prerequisite;
        }
        save(root, &manifest)?;
        return status(root);
    };
    if cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Scrapling update cancelled",
        ));
    }
    manifest.progress = "installing".into();
    save(root, &manifest)?;
    let log = crate::runtime_log::RuntimeLog::new(&root.join("logs"), "scrapling");
    log.event(
        "INFO",
        "scrapling",
        "Installing an isolated runtime candidate",
    );
    match install(root, &url, &mut cancelled).and_then(|(entry, staging)| {
        let next = checked_activation(root, &manifest, entry, |runtime| {
            parser_check(runtime, &mut cancelled)
        })?;
        if cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Scrapling update cancelled",
            ));
        }
        save(root, &next)?;
        staging.keep();
        Ok(())
    }) {
        Ok(()) => {
            log.event(
                "INFO",
                "scrapling",
                "Reloaded runtime passed parser and protocol checks",
            );
            return status(root);
        }
        Err(error) if error.kind() == io::ErrorKind::Interrupted || cancelled() => {
            manifest.progress = "cancelled".into();
            manifest.compatibility_reason = Some("Scrapling installation cancelled".into());
        }
        Err(error) if install::prerequisite_failure(&error).is_some() => {
            manifest.progress = "failed".into();
            manifest.prerequisite_failure =
                install::prerequisite_failure(&error).map(str::to_owned);
            manifest
                .compatibility_reason
                .clone_from(&manifest.prerequisite_failure);
            log.event(
                "WARNING",
                "scrapling",
                "Runtime installation paused until the Python prerequisite is repaired",
            );
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::InvalidData | io::ErrorKind::Unsupported
            ) =>
        {
            block(
                &mut manifest,
                "Scrapling candidate failed integrity or parser checks",
            );
            log.event(
                "WARNING",
                "scrapling",
                "Runtime candidate blocked after validation failed",
            );
        }
        Err(_) => {
            manifest.progress = "failed".into();
            manifest.compatibility_reason = Some(
                "Scrapling could not be installed; check Python 3.11+ and network access".into(),
            );
            log.event(
                "WARNING",
                "scrapling",
                "Runtime installation did not complete",
            );
        }
    }
    save(root, &manifest)?;
    status(root)
}

fn needs_install(root: &Path, manifest: &ScraplingManifest) -> bool {
    manifest
        .active_generation
        .as_deref()
        .is_none_or(|generation| runtime(root, manifest, generation).is_err())
}

fn checked_activation(
    root: &Path,
    manifest: &ScraplingManifest,
    entry: RuntimeEntry,
    check: impl FnOnce(&Runtime) -> io::Result<()>,
) -> io::Result<ScraplingManifest> {
    let mut next = manifest.clone();
    next.previous_generation = [&manifest.active_generation, &manifest.previous_generation]
        .into_iter()
        .filter_map(|generation| generation.as_deref())
        .find(|generation| {
            *generation != entry.generation.as_str() && runtime(root, manifest, generation).is_ok()
        })
        .map(str::to_owned);
    next.active_generation = Some(entry.generation.clone());
    next.installed_version = Some(entry.version.clone());
    next.active_version = Some(entry.version.clone());
    next.known_good_version = Some(entry.version.clone());
    next.progress = "current".into();
    next.compatibility_reason = None;
    next.prerequisite_failure = None;
    next.blocked_candidates
        .retain(|version| version != &entry.version);
    let generation = entry.generation.clone();
    next.runtimes.push(entry);
    let mut scratch = Staging::new(&directory(root), "activation-")?;
    let path = scratch.path()?.join("manifest.json");
    atomic::write_json(&path, &serde_json::to_value(next)?)?;
    let reloaded = read_manifest(&path)?;
    check(&runtime(root, &reloaded, &generation)?)?;
    scratch.cleanup()?;
    Ok(reloaded)
}

fn interpreter(dir: &Path) -> PathBuf {
    dir.join(if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python"
    })
}

#[cfg(feature = "test-support")]
#[doc(hidden)]
#[path = "scrapling_updates_testing.rs"]
pub mod testing;
