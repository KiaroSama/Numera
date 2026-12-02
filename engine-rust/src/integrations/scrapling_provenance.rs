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
pub(super) fn verify_bootstrap(output: &[u8]) -> io::Result<()> {
    let python: PythonIdentity = serde_json::from_slice(output).map_err(|_| invalid())?;
    supported_python(&python).map(|_| ())
}
pub(super) const MANIFEST: &str = "numera-runtime-provenance.json";
pub(super) const MAX_REPORT: usize = 1024 * 1024;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PythonIdentity {
    version: String,
    implementation: String,
    cache_tag: String,
    abi: String,
    interpreter_platform: String,
    supported_build: bool,
    system: String,
    machine: String,
    executable_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inspection {
    python: PythonIdentity,
    packages: BTreeMap<String, String>,
    fetchers_available: bool,
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Dependency {
    name: String,
    version: String,
    #[serde(rename = "wheel_filename")]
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
    scrapling_version: String,
    platform: String,
    arch: String,
    python_implementation: String,
    python_version: String,
    python_abi: String,
    python_executable_source: String,
    packages: Vec<Dependency>,
    pub(super) fetchers_available: bool,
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
    executable_source: &str,
) -> io::Result<Provenance> {
    if report.len() > MAX_REPORT || inspection.len() > 64 * 1024 {
        return Err(invalid());
    }
    let expected = locked()?;
    let report: Value = serde_json::from_slice(report).map_err(|_| invalid())?;
    let snapshot: Inspection = serde_json::from_slice(inspection).map_err(|_| invalid())?;
    let (platform, arch) = supported_python(&snapshot.python)?;
    if report["version"] != "1"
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
        scrapling_version: super::VERSION.into(),
        platform: platform.into(),
        arch: arch.into(),
        python_implementation: snapshot.python.implementation.clone(),
        python_version: snapshot.python.version.clone(),
        python_abi: snapshot.python.abi.clone(),
        python_executable_source: executable_source.into(),
        fetchers_available: snapshot.fetchers_available,
        python: snapshot.python,
        bootstrap_tools,
        packages: dependencies.clone(),
        dependencies,
    })
}

fn architecture(machine: &str) -> Option<&'static str> {
    match machine.to_ascii_lowercase().as_str() {
        "x86_64" | "amd64" => Some("x64"),
        "aarch64" | "arm64" => Some("arm64"),
        _ => None,
    }
}

fn supported_python(python: &PythonIdentity) -> io::Result<(&'static str, &'static str)> {
    let unsupported = || {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "Scrapling requires a supported 64-bit CPython 3.11-3.15 build on Windows or Linux",
        )
    };
    let version = python
        .version
        .split('.')
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| unsupported())?;
    let platform = match python.system.as_str() {
        "Windows" => "windows",
        "Linux" => "linux",
        _ => return Err(unsupported()),
    };
    let arch = architecture(&python.machine).ok_or_else(unsupported)?;
    if !matches!(version.as_slice(), [3, 11..=15, _])
        || python.implementation != "cpython"
        || !python.supported_build
        || python.abi.is_empty()
        || !python
            .interpreter_platform
            .starts_with(if platform == "windows" {
                "win-"
            } else {
                "linux-"
            })
        || python
            .interpreter_platform
            .rsplit('-')
            .next()
            .and_then(architecture)
            != Some(arch)
    {
        return Err(unsupported());
    }
    Ok((platform, arch))
}

pub(super) fn load(runtime: &Path) -> io::Result<Provenance> {
    let bytes = read_bounded(&runtime.join(MANIFEST), 64 * 1024)?;
    let record: Provenance = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let expected = locked()?;
    let (platform, arch) = supported_python(&record.python)?;
    let mut seen = BTreeSet::new();
    if record.schema_version != 1
        || record.scrapling_version != super::VERSION
        || record.requirements_sha256 != digest(REQUIREMENTS.as_bytes())
        || !hash(&record.worker_sha256)
        || !hash(&record.python.executable_sha256)
        || record.platform != platform
        || record.arch != arch
        || record.python_implementation != record.python.implementation
        || record.python_version != record.python.version
        || record.python_abi != record.python.abi
        || !matches!(
            record.python_executable_source.as_str(),
            "system_path" | "configured"
        )
        || record.packages != record.dependencies
        || record.packages.len() != expected.len()
        || record.packages.iter().any(|package| {
            !seen.insert(package.name.as_str())
                || !expected.get(&package.name).is_some_and(|pin| {
                    package.version == pin.version
                        && pin.hashes.contains(&package.sha256)
                        && (package.name != "scrapling" || package.artifact == super::WHEEL)
                })
        })
    {
        return Err(invalid());
    }
    Ok(record)
}

pub(super) fn verify_interpreter(record: &Provenance, interpreter: &Path) -> io::Result<()> {
    const MAX_EXECUTABLE: u64 = 64 * 1024 * 1024;
    let metadata = interpreter.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_EXECUTABLE {
        return Err(invalid());
    }
    let mut executable = fs::File::open(interpreter)?;
    let mut hash = Sha256::new();
    let mut bytes = 0;
    let mut buffer = [0; 8192];
    loop {
        let count = executable.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        bytes += count as u64;
        if bytes > MAX_EXECUTABLE {
            return Err(invalid());
        }
        hash.update(&buffer[..count]);
    }
    let observed = hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    if observed != record.python.executable_sha256 {
        return Err(invalid());
    }
    Ok(())
}

pub(super) fn status(runtime: &Path) -> Value {
    match load(runtime) {
        Ok(provenance) => json!({"state":"recorded","manifest":provenance}),
        Err(error) if error.kind() == io::ErrorKind::NotFound => json!({"state":"unrecorded"}),
        _ => json!({"state":"invalid"}),
    }
}
