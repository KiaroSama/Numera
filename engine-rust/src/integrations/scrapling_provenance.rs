//! Reconcile pip's artifact report with the complete reviewed parser lock.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::Path,
};

pub(super) const REQUIREMENTS: &str =
    include_str!("../../requirements/scrapling-parser/requirements.txt");
pub(super) const INSPECT: &str = include_str!("scrapling_provenance.py");
pub(super) const MANIFEST: &str = "numera-runtime-provenance.json";
pub(super) const MAX_REPORT: usize = 1024 * 1024;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PythonIdentity {
    version: String,
    implementation: String,
    cache_tag: String,
    system: String,
    machine: String,
    executable_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inspection {
    python: PythonIdentity,
    packages: BTreeMap<String, String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Dependency {
    name: String,
    version: String,
    artifact: String,
    sha256: String,
    source: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Provenance {
    schema_version: u8,
    captured_at_utc: String,
    requirements_sha256: String,
    worker_sha256: String,
    python: PythonIdentity,
    bootstrap_tools: BTreeMap<String, String>,
    dependencies: Vec<Dependency>,
}

struct Locked {
    version: String,
    hashes: BTreeSet<String>,
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Parser runtime does not match its reviewed dependency lock",
    )
}

fn hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn name(value: &str) -> String {
    value.to_ascii_lowercase().replace(['_', '.'], "-")
}

fn locked() -> io::Result<BTreeMap<String, Locked>> {
    let mut entries = BTreeMap::<String, Locked>::new();
    let mut current = None::<String>;
    for token in REQUIREMENTS
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(str::split_whitespace)
        .filter(|token| *token != "\\")
    {
        if let Some(digest) = token.strip_prefix("--hash=sha256:") {
            if !hash(digest) {
                return Err(invalid());
            }
            entries
                .get_mut(current.as_deref().ok_or_else(invalid)?)
                .ok_or_else(invalid)?
                .hashes
                .insert(digest.into());
        } else {
            let (package, version) = token.split_once("==").ok_or_else(invalid)?;
            if package.is_empty()
                || !package
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
                || version.is_empty()
                || !version
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b'.')
            {
                return Err(invalid());
            }
            if entries
                .insert(
                    package.into(),
                    Locked {
                        version: version.into(),
                        hashes: BTreeSet::new(),
                    },
                )
                .is_some()
            {
                return Err(invalid());
            }
            current = Some(package.into());
        }
    }
    let scrapling = entries.get("scrapling").ok_or_else(invalid)?;
    if entries.values().any(|entry| entry.hashes.is_empty())
        || scrapling.version != super::VERSION
        || scrapling.hashes != BTreeSet::from([super::SHA256.into()])
    {
        return Err(invalid());
    }
    Ok(entries)
}

pub(super) fn install_requirements() -> io::Result<String> {
    locked()?;
    // Keep the already verified wheel as the exact input; pip must not select
    // a second Scrapling candidate from an index or from its cache.
    let expected = format!("scrapling=={}", super::VERSION);
    Ok(REQUIREMENTS
        .lines()
        .map(|line| {
            if let Some(rest) = line.strip_prefix(&expected) {
                format!("./{}{rest}", super::WHEEL)
            } else {
                line.into()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n")
}

pub(super) fn read_bounded(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid());
    }
    Ok(bytes)
}

pub(super) fn validate(
    report: &[u8],
    inspection: &[u8],
    wheel: &Path,
    source: &str,
) -> io::Result<Provenance> {
    if report.len() > MAX_REPORT || inspection.len() > 64 * 1024 {
        return Err(invalid());
    }
    let expected = locked()?;
    let report: Value = serde_json::from_slice(report).map_err(|_| invalid())?;
    let snapshot: Inspection = serde_json::from_slice(inspection).map_err(|_| invalid())?;
    let version = snapshot
        .python
        .version
        .split('.')
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| invalid())?;
    if report["version"] != "1"
        || version.len() != 3
        || version[0] != 3
        || version[1] < 11
        || snapshot.python.implementation != "cpython"
        || !hash(&snapshot.python.executable_sha256)
        || report["environment"]["python_full_version"] != snapshot.python.version
        || report["environment"]["implementation_name"] != snapshot.python.implementation
        || report["environment"]["platform_system"] != snapshot.python.system
        || report["environment"]["platform_machine"] != snapshot.python.machine
        || report["pip_version"].as_str() != snapshot.packages.get("pip").map(String::as_str)
    {
        return Err(invalid());
    }
    let installs = report["install"]
        .as_array()
        .filter(|items| items.len() == expected.len())
        .ok_or_else(invalid)?;
    let local = reqwest::Url::from_file_path(wheel).map_err(|_| invalid())?;
    let source_url = reqwest::Url::parse(source).map_err(|_| invalid())?;
    if source_url.scheme() != "https"
        || source_url.host_str() != Some("files.pythonhosted.org")
        || source_url.port().is_some()
        || !source_url.username().is_empty()
        || source_url.password().is_some()
        || source_url.query().is_some()
        || source_url.fragment().is_some()
        || source_url.path_segments().and_then(Iterator::last) != Some(super::WHEEL)
    {
        return Err(invalid());
    }
    let mut seen = BTreeSet::new();
    let mut dependencies = Vec::new();
    for item in installs {
        let package = name(item["metadata"]["name"].as_str().ok_or_else(invalid)?);
        let approved = expected.get(&package).ok_or_else(invalid)?;
        if !seen.insert(package.clone())
            || item["metadata"]["version"] != approved.version
            || snapshot.packages.get(&package) != Some(&approved.version)
        {
            return Err(invalid());
        }
        let digest = item["download_info"]["archive_info"]["hashes"]["sha256"]
            .as_str()
            .ok_or_else(invalid)?;
        if !approved.hashes.contains(digest) {
            return Err(invalid());
        }
        let url = reqwest::Url::parse(item["download_info"]["url"].as_str().ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        let filename = url
            .path_segments()
            .and_then(Iterator::last)
            .filter(|file| file.ends_with(".whl"))
            .ok_or_else(invalid)?;
        let origin = if package == "scrapling" {
            if url != local || filename != super::WHEEL {
                return Err(invalid());
            }
            source.to_owned()
        } else {
            if url.scheme() != "https"
                || url.host_str() != Some("files.pythonhosted.org")
                || url.port().is_some()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(invalid());
            }
            url.to_string()
        };
        dependencies.push(Dependency {
            name: package,
            version: approved.version.clone(),
            artifact: filename.into(),
            sha256: digest.into(),
            source: origin,
        });
    }
    let mut bootstrap_tools = BTreeMap::new();
    for (package, version) in snapshot.packages {
        if expected.contains_key(&package) {
            continue;
        }
        if !["pip", "setuptools"].contains(&package.as_str()) {
            return Err(invalid());
        }
        bootstrap_tools.insert(package, version);
    }
    if !bootstrap_tools.contains_key("pip") {
        return Err(invalid());
    }
    dependencies.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Provenance {
        schema_version: 1,
        captured_at_utc: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        requirements_sha256: digest(REQUIREMENTS.as_bytes()),
        worker_sha256: digest(include_bytes!("scrapling_worker.py")),
        python: snapshot.python,
        bootstrap_tools,
        dependencies,
    })
}

pub(super) fn status(runtime: &Path) -> Value {
    let path = runtime.join(MANIFEST);
    match read_bounded(&path, 64 * 1024)
        .and_then(|bytes| serde_json::from_slice::<Provenance>(&bytes).map_err(|_| invalid()))
    {
        Ok(provenance) if provenance.schema_version == 1 => {
            json!({"state":"recorded","manifest":provenance})
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => json!({"state":"unrecorded"}),
        _ => json!({"state":"invalid"}),
    }
}
