//! Independent Scrapling runtime installation and atomic activation.
use super::{
    scrapling,
    worker_protocol::{ExtractStatus, ParserRequest, SCHEMA_VERSION},
};
use crate::{
    ownership::capture,
    storage::{archive_paths::Staging, atomic, locks::DataLock},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const VERSION: &str = "0.5.1";
const WHEEL: &str = "scrapling-0.5.1-py3-none-any.whl";
const SHA256: &str = "c9eb0ef22a05e00e19827a179544fea2bc91b663585f637d428453d3b00ceb17";
const METADATA: &str = "https://pypi.org/pypi/scrapling/json";
const NETWORK_BUDGET: Duration = Duration::from_secs(12);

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
    generation: String,
}

fn directory(root: &Path) -> PathBuf {
    root.join("scrapling")
}
fn manifest_path(root: &Path) -> PathBuf {
    directory(root).join("manifest.json")
}
fn read(root: &Path) -> io::Result<ScraplingManifest> {
    let path = manifest_path(root);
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
    let mut result = serde_json::to_value(read(root)?)?;
    if result["progress"] == "installing" && lock(root)?.acquire(Duration::ZERO).is_ok() {
        result["progress"] = "interrupted".into();
    }
    result["enabled"] = (!disabled()).into();
    result["available"] = (!disabled() && result["active_version"].is_string()).into();
    result["capabilities"] = json!({"page_html":true,"firefox":"parser_only","cdp_attach":false,"http_isolated":true,"request_recording":false,"retention":false,"ad_blocking":false,"shares_browser_identity":false});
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

fn runtime(root: &Path, manifest: &ScraplingManifest, generation: &str) -> io::Result<Runtime> {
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
    crate::storage::paths::safe_id(generation).map_err(io::Error::other)?;
    Ok(Runtime {
        version: item.version.clone(),
        python: interpreter(&directory(root).join(generation)),
        generation: generation.into(),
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
    state.active_generation = state.previous_generation.take();
    state.active_version = state
        .active_generation
        .as_deref()
        .map(|g| runtime(root, &state, g).map(|r| r.version))
        .transpose()?;
    state.known_good_version.clone_from(&state.active_version);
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

fn install_if(
    root: &Path,
    automatic: bool,
    mut cancelled: impl FnMut() -> bool,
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
    if automatic && !manifest.auto_update {
        return status(root);
    }
    let candidate = update_metadata(&mut manifest)?;
    let Some(url) = candidate.filter(|_| manifest.active_version.as_deref() != Some(VERSION))
    else {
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
    match install(root, &url, &mut cancelled) {
        Ok(entry) => {
            manifest
                .previous_generation
                .clone_from(&manifest.active_generation);
            manifest.active_generation = Some(entry.generation.clone());
            manifest.installed_version = Some(entry.version.clone());
            manifest.active_version = Some(entry.version.clone());
            manifest.known_good_version = Some(entry.version.clone());
            manifest.progress = "current".into();
            manifest.compatibility_reason = None;
            manifest.runtimes.push(entry);
            log.event(
                "INFO",
                "scrapling",
                "Runtime passed parser and protocol checks",
            );
        }
        Err(error) if error.kind() == io::ErrorKind::Interrupted || cancelled() => {
            manifest.progress = "cancelled".into();
            manifest.compatibility_reason = Some("Scrapling installation cancelled".into());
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

fn interpreter(dir: &Path) -> PathBuf {
    dir.join(if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python"
    })
}

fn install(
    root: &Path,
    url: &reqwest::Url,
    mut cancelled: impl FnMut() -> bool,
) -> io::Result<RuntimeEntry> {
    let directory = directory(root);
    let mut scratch = Staging::new(&directory, "install-input-")?;
    let input = scratch.path()?;
    let wheel = input.join(WHEEL);
    let bytes = fetch(url.as_str(), 512 * 1024)?;
    if Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()
        != SHA256
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Scrapling wheel hash mismatch",
        ));
    }
    fs::write(&wheel, bytes)?;
    // Venv launchers contain the absolute creation path; only the manifest is moved atomically.
    let candidate = Staging::new(&directory, "runtime-0.5.1-")?;
    let path = candidate.path()?;
    let python = std::env::var_os("NUMERA_SCRAPLING_PYTHON").map_or_else(
        || {
            PathBuf::from(if cfg!(windows) {
                "python.exe"
            } else {
                "python3"
            })
        },
        PathBuf::from,
    );
    run(scrapling::python(&python).arg("-c").arg("import sys, venv; assert sys.version_info >= (3,11); venv.EnvBuilder(with_pip=True).create(sys.argv[1])").arg(path).current_dir(input), &mut cancelled)?;
    let executable = interpreter(path);
    run(
        scrapling::python(&executable)
            .arg("-m")
            .arg("pip")
            .arg("--isolated")
            .arg("--disable-pip-version-check")
            .arg("--no-input")
            .arg("--no-cache-dir")
            .arg("install")
            .arg("--only-binary=:all:")
            .arg("--index-url")
            .arg("https://pypi.org/simple/")
            .arg(&wheel)
            .current_dir(input),
        &mut cancelled,
    )?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::other("Invalid runtime directory name"))?;
    let generation = file_name.to_owned();
    let runtime = Runtime {
        version: VERSION.into(),
        python: executable,
        generation: generation.clone(),
    };
    let selectors = ["p::text".to_owned()];
    let health = ParserRequest {
        schema_version: SCHEMA_VERSION,
        job_id: "health",
        html_snapshot: "<p>numera-health</p>",
        selectors: &selectors,
        max_bytes: 256,
        truncated: false,
    };
    let response = scrapling::parse(&runtime, &health, Duration::from_secs(8), &mut cancelled)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::Interrupted {
                error
            } else {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Scrapling parser startup or protocol check failed",
                )
            }
        })?;
    if response.status != ExtractStatus::Succeeded || response.rows != [["numera-health"]] {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Scrapling health extraction failed",
        ));
    }
    scratch.cleanup()?;
    candidate.keep();
    Ok(RuntimeEntry {
        version: VERSION.into(),
        generation,
    })
}

fn run(command: &mut Command, cancelled: impl FnMut() -> bool) -> io::Result<()> {
    let output = capture::run_controlled(
        command,
        scrapling::limits(Duration::from_secs(80), 64 * 1024),
        cancelled,
    )
    .map_err(|e| io::Error::new(e.kind(), "Scrapling installation process did not finish"))?;
    if output.exit != 0 {
        return Err(io::Error::other("Scrapling installation process failed"));
    }
    Ok(())
}

fn fetch(url: &str, limit: usize) -> io::Result<Vec<u8>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(NETWORK_BUDGET)
            .build()
            .map_err(crate::network::failure)?;
        let mut response = client
            .get(url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(crate::network::failure)?;
        let mut out = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(crate::network::failure)? {
            if chunk.len() > limit.saturating_sub(out.len()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Scrapling metadata or wheel exceeds its limit",
                ));
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_metadata_leaves_active_generation_and_preferences_unchanged() -> io::Result<()> {
        let mut state = ScraplingManifest {
            active_version: Some(VERSION.into()),
            active_generation: Some("active".into()),
            ..ScraplingManifest::default()
        };
        assert!(
            process_metadata(
                &mut state,
                Err(io::Error::from(io::ErrorKind::NotConnected))
            )?
            .is_none()
        );
        assert_eq!(state.progress, "unavailable");
        assert_eq!(state.active_generation.as_deref(), Some("active"));
        assert_eq!(state.latest_upstream_version, None);
        assert!(!state.auto_update);
        Ok(())
    }

    #[test]
    fn rollback_keeps_job_runtime_pinned_and_persists_blocked_candidate() -> io::Result<()> {
        let mut temporary = Staging::new(&std::env::temp_dir(), "scrapling-rollback-test-")?;
        let root = temporary.path()?;
        fs::create_dir_all(directory(root))?;
        let state = ScraplingManifest {
            active_generation: Some("candidate".into()),
            previous_generation: Some("previous".into()),
            installed_version: Some(VERSION.into()),
            active_version: Some(VERSION.into()),
            known_good_version: Some(VERSION.into()),
            runtimes: ["candidate", "previous"]
                .map(|generation| RuntimeEntry {
                    version: VERSION.into(),
                    generation: generation.into(),
                })
                .into(),
            ..ScraplingManifest::default()
        };
        save(root, &state)?;
        let pinned = runtime(root, &state, "candidate")?;
        rollback(root, &pinned)?;
        let state = read(root)?;
        assert_eq!(state.active_generation.as_deref(), Some("previous"));
        assert_ne!(runtime(root, &state, "previous")?.python, pinned.python);
        assert_eq!(state.blocked_candidates, [VERSION]);
        temporary.cleanup()
    }

    #[test]
    fn candidate_rejects_unapproved_version_and_hash() {
        let metadata = json!({"info":{"version":VERSION,"name":"scrapling"},"urls":[{"filename":WHEEL,"yanked":false,"url":format!("https://files.pythonhosted.org/packages/{WHEEL}"),"digests":{"sha256":SHA256}}]});
        assert!(candidate(&metadata).is_ok());
        let mut bad = metadata;
        bad["urls"][0]["digests"]["sha256"] = "wrong".into();
        assert!(candidate(&bad).is_err());
        bad["info"]["version"] = "9.0".into();
        assert!(candidate(&bad).is_err());
    }
}
