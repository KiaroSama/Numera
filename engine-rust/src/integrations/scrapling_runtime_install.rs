//! Install and probe an isolated, hash-locked parser generation.
use super::{
    Runtime, RuntimeEntry, SHA256, VERSION, WHEEL, directory, interpreter, provenance,
    validate_generation_id,
};
use crate::{
    integrations::{
        scrapling,
        worker_protocol::{ExtractStatus, ParserRequest, SCHEMA_VERSION},
    },
    ownership::capture,
    storage::{archive_paths::Staging, atomic},
};
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const NETWORK_BUDGET: Duration = Duration::from_secs(12);
const PYTHON_PREREQUISITE: &str = concat!(
    "Scrapling requires working 64-bit CPython 3.11-3.15 on Windows or Linux; ",
    "set NUMERA_SCRAPLING_PYTHON to a supported interpreter with venv support, then retry manually"
);

pub(super) fn install(
    root: &Path,
    url: &reqwest::Url,
    mut cancelled: impl FnMut() -> bool,
) -> io::Result<(RuntimeEntry, Staging)> {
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
    let requirements = input.join("requirements.txt");
    fs::write(&requirements, provenance::install_requirements()?)?;
    let install_report = input.join("install-report.json");
    // Venv launchers contain the absolute creation path; only the manifest is moved atomically.
    let candidate = Staging::new(&directory, "gen-")?;
    let path = candidate.path()?;
    let configured = std::env::var_os("NUMERA_SCRAPLING_PYTHON");
    let executable_source = if configured.is_some() {
        "configured"
    } else {
        "system_path"
    };
    let python = configured.map_or_else(
        || {
            PathBuf::from(if cfg!(windows) {
                "python.exe"
            } else {
                "python3"
            })
        },
        PathBuf::from,
    );
    verify_bootstrap(run_output(
        scrapling::python(&python)
            .args(["-c", provenance::INSPECT, "--bootstrap"])
            .current_dir(input),
        &mut cancelled,
    ))?;
    run(
        scrapling::python(&python)
            .args(["-m", "venv"])
            .arg(path)
            .current_dir(input),
        &mut cancelled,
    )
    .map_err(prerequisite)?;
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
            .arg("--quiet")
            .arg("--only-binary=:all:")
            .arg("--require-hashes")
            .arg("--no-deps")
            .arg("--index-url")
            .arg("https://pypi.org/simple/")
            .arg("--report")
            .arg(&install_report)
            .arg("--requirement")
            .arg(&requirements)
            .current_dir(input),
        &mut cancelled,
    )?;
    run(
        scrapling::python(&executable)
            .args([
                "-m",
                "pip",
                "--isolated",
                "--disable-pip-version-check",
                "check",
            ])
            .current_dir(input),
        &mut cancelled,
    )?;
    let inspection = run_output(
        scrapling::python(&executable)
            .arg("-c")
            .arg(provenance::INSPECT)
            .current_dir(input),
        &mut cancelled,
    )?;
    let provenance = provenance::validate(
        &provenance::read_bounded(&install_report, provenance::MAX_REPORT)?,
        &inspection,
        &wheel.canonicalize()?,
        url.as_str(),
        executable_source,
    )?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::other("Invalid runtime directory name"))?;
    let generation = file_name.to_owned();
    validate_generation_id(&generation)?;
    atomic::write_json(
        &path.join(provenance::MANIFEST),
        &serde_json::to_value(provenance)?,
    )?;
    scratch.cleanup()?;
    Ok((
        RuntimeEntry {
            version: VERSION.into(),
            generation,
        },
        candidate,
    ))
}

pub(super) fn verify_bootstrap(output: io::Result<Vec<u8>>) -> io::Result<()> {
    output
        .and_then(|output| provenance::verify_bootstrap(&output))
        .map_err(prerequisite)
}

#[derive(Debug)]
struct PythonPrerequisite;

impl std::fmt::Display for PythonPrerequisite {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(PYTHON_PREREQUISITE)
    }
}

impl std::error::Error for PythonPrerequisite {}

fn prerequisite(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::Interrupted {
        error
    } else {
        io::Error::new(error.kind(), PythonPrerequisite)
    }
}

pub(super) fn prerequisite_failure(error: &io::Error) -> Option<&'static str> {
    error
        .get_ref()?
        .downcast_ref::<PythonPrerequisite>()
        .map(|_| PYTHON_PREREQUISITE)
}

pub(super) fn parser_check(
    runtime: &Runtime,
    mut cancelled: impl FnMut() -> bool,
) -> io::Result<()> {
    let selectors = ["p::text".to_owned()];
    let health = ParserRequest {
        schema_version: SCHEMA_VERSION,
        job_id: "health",
        html_snapshot: "<p>numera-health</p>",
        base_url: None,
        extract_links: false,
        adaptive: false,
        cdp: None,
        selectors: &selectors,
        max_bytes: 256,
        truncated: false,
    };
    let response = scrapling::parse(runtime, &health, Duration::from_secs(8), &mut cancelled)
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
    Ok(())
}

fn run(command: &mut Command, cancelled: impl FnMut() -> bool) -> io::Result<()> {
    run_output(command, cancelled).map(|_| ())
}

fn run_output(command: &mut Command, cancelled: impl FnMut() -> bool) -> io::Result<Vec<u8>> {
    let output = capture::run_controlled(
        command,
        scrapling::limits(Duration::from_secs(80), 64 * 1024),
        cancelled,
    )
    .map_err(|e| io::Error::new(e.kind(), "Scrapling installation process did not finish"))?;
    if output.exit != 0 {
        return Err(io::Error::other("Scrapling installation process failed"));
    }
    Ok(output.stdout)
}

pub(super) fn fetch(url: &str, limit: usize) -> io::Result<Vec<u8>> {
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
