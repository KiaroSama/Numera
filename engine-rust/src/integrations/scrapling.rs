//! Optional parser processes never receive browser credentials or own browser sessions.
use super::{
    scrapling_updates::{self, Runtime},
    worker_protocol::{
        ExtractMode, ExtractRequest, ExtractResult, ExtractStatus, MAX_OUTPUT, ParserRequest,
        SCHEMA_VERSION,
    },
};
use crate::{
    browser::automation::Automation,
    ownership::capture::{self, Limits},
    storage::{archive_paths::Staging, locks::DataLock, repo::RepoError},
};
use std::{
    fs, io,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

const SCRIPT: &str = include_str!("scrapling_worker.py");

pub(crate) fn extract(
    root: &Path,
    browser: &Automation<'_>,
    mut request: ExtractRequest,
    mut cancelled: impl FnMut() -> bool,
) -> Result<ExtractResult, RepoError> {
    let origin = request.validate()?.origin().ascii_serialization();
    let job_id = match request.job_id.take() {
        Some(id) => id,
        None => super::id()?,
    };
    let control = super::extraction_control::start(root, &job_id)?;
    let mut cancelled = || cancelled() || control.cancelled();
    let mut result = ExtractResult {
        schema_version: SCHEMA_VERSION,
        job_id,
        status: ExtractStatus::Unavailable,
        rows: vec![],
        warnings: vec![],
        truncated: false,
        runtime_version: None,
    };
    if cancelled() {
        result.status = ExtractStatus::Cancelled;
        return Ok(result);
    }
    if request.mode == ExtractMode::CdpAttach {
        result
            .warnings
            .push("CDP attachment is disabled; use an owned page HTML snapshot".into());
        return Ok(result);
    }
    let Some(runtime) = scrapling_updates::active(root)? else {
        result
            .warnings
            .push("No compatible Scrapling runtime is active".into());
        return Ok(result);
    };
    // Cross-process slots bound parser and snapshot work without locking the browser registry.
    let locks = (0..4)
        .map(|slot| DataLock::for_file(&root.join(format!("scrapling/slot-{slot}"))))
        .collect::<io::Result<Vec<_>>>()?;
    let Some(_slot) = locks
        .iter()
        .find_map(|lock| lock.acquire(Duration::ZERO).ok())
    else {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "All Scrapling extraction slots are busy",
        )
        .into());
    };
    let end = Instant::now() + Duration::from_millis(request.deadline_ms);
    let (html, truncated) = match request.mode {
        ExtractMode::PageHtml => {
            let id = request
                .profile_id
                .as_deref()
                .ok_or_else(|| io::Error::other("Profile ID is missing"))?;
            let snapshot = browser.html_snapshot(
                id,
                &origin,
                request.max_bytes,
                end.saturating_duration_since(Instant::now())
                    .min(Duration::from_secs(10)),
            )?;
            (
                snapshot["html"]
                    .as_str()
                    .ok_or_else(|| io::Error::other("HTML snapshot missing"))?
                    .to_owned(),
                snapshot["truncated"] == true,
            )
        }
        ExtractMode::HttpIsolated => {
            let url = request
                .url
                .as_deref()
                .ok_or_else(|| io::Error::other("Isolated HTTP URL is missing"))?;
            let url = reqwest::Url::parse(url).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "Invalid isolated HTTP URL")
            })?;
            if url.origin().ascii_serialization() != origin
                || !url.username().is_empty()
                || url.password().is_some()
                || url.fragment().is_some()
            {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "Isolated HTTP URL must match the authorized origin and contain no credentials or fragment").into());
            }
            let budget = end.saturating_duration_since(Instant::now());
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            rt.block_on(isolated_html(url, budget, request.max_bytes))?
        }
        ExtractMode::CdpAttach => return Ok(result),
    };
    result.runtime_version = Some(runtime.version.clone());
    result.truncated = truncated;
    let input = ParserRequest {
        schema_version: SCHEMA_VERSION,
        job_id: &result.job_id,
        html_snapshot: &html,
        selectors: &request.selectors,
        max_bytes: request.max_bytes.min(MAX_OUTPUT),
        truncated,
    };
    type Kind = io::ErrorKind;
    match parse(
        &runtime,
        &input,
        end.saturating_duration_since(Instant::now()),
        &mut cancelled,
    ) {
        Ok(response) => Ok(response),
        Err(error) if error.kind() == Kind::Interrupted || cancelled() => {
            result.status = ExtractStatus::Cancelled;
            Ok(result)
        }
        Err(error) if error.kind() == Kind::TimedOut => {
            result.status = ExtractStatus::OutcomeUnknown;
            result
                .warnings
                .push("The extraction deadline expired".into());
            Ok(result)
        }
        Err(_) => {
            scrapling_updates::rollback(root, &runtime)?;
            result.status = ExtractStatus::OutcomeUnknown;
            result.warnings.push(
                "The Scrapling process returned no trustworthy result; its runtime was disabled"
                    .into(),
            );
            Ok(result)
        }
    }
}

pub(super) fn parse(
    runtime: &Runtime,
    input: &ParserRequest<'_>,
    budget: Duration,
    mut cancelled: impl FnMut() -> bool,
) -> io::Result<ExtractResult> {
    if cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Extraction cancelled",
        ));
    }
    if budget.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Extraction deadline expired",
        ));
    }
    let mut scratch = Staging::new(&std::env::temp_dir(), "numera-scrapling-")?;
    let request = scratch.path()?.join("request.json");
    fs::write(&request, serde_json::to_vec(input)?)?;
    let output = capture::run_controlled(
        python(&runtime.python)
            .arg("-c")
            .arg(SCRIPT)
            .arg(&request)
            .current_dir(scratch.path()?),
        limits(budget, 256 * 1024),
        cancelled,
    )
    .map_err(|error| {
        io::Error::new(
            error.kind(),
            "Scrapling process did not settle with a result",
        )
    });
    scratch.cleanup()?;
    let output = output?;
    if output.exit != 0 {
        return Err(io::Error::other(
            "Scrapling process failed to start or complete",
        ));
    }
    let response: ExtractResult = serde_json::from_slice(&output.stdout)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid Scrapling response"))?;
    let output_bytes = response
        .rows
        .iter()
        .flatten()
        .map(String::len)
        .sum::<usize>();
    if response.schema_version != SCHEMA_VERSION
        || response.job_id != input.job_id
        || response.runtime_version.as_deref() != Some(runtime.version.as_str())
        || !matches!(
            response.status,
            ExtractStatus::Succeeded | ExtractStatus::InvalidSelector
        )
        || (response.status == ExtractStatus::Succeeded
            && response.rows.len() != input.selectors.len())
        || response.rows.iter().any(|row| row.len() > 200)
        || output_bytes > input.max_bytes
        || response.warnings.len() > 4
        || response.warnings.iter().any(|warning| warning.len() > 128)
        || (!response.truncated && input.truncated)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Scrapling response did not match its request",
        ));
    }
    Ok(response)
}

pub(super) fn python(executable: &Path) -> Command {
    let mut command = Command::new(executable);
    command.env_clear();
    for key in [
        "PATH",
        "SYSTEMROOT",
        "WINDIR",
        "TEMP",
        "TMP",
        "TMPDIR",
        "LD_LIBRARY_PATH",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command.arg("-I").arg("-B");
    command
}

pub(super) const fn limits(wall: Duration, bytes: usize) -> Limits {
    Limits {
        wall,
        idle: wall,
        bytes,
        cleanup: Duration::from_secs(4),
    }
}

async fn isolated_html(
    url: reqwest::Url,
    budget: Duration,
    limit: usize,
) -> io::Result<(String, bool)> {
    tokio::time::timeout(budget, async move {
        let host = url.host_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Isolated HTTP host is required",
            )
        })?;
        let port = url.port_or_known_default().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "Isolated HTTP port is invalid")
        })?;
        let addresses: Vec<_> = tokio::net::lookup_host((host.trim_matches(['[', ']']), port))
            .await?
            .collect();
        if addresses.is_empty()
            || addresses
                .iter()
                .any(|address| !crate::network::public_ip::is_global(address.ip()))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Isolated HTTP requires a public destination",
            ));
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(host, &addresses)
            .timeout(budget)
            .build()
            .map_err(crate::network::failure)?;
        let mut response = client
            .get(url)
            .send()
            .await
            .map_err(crate::network::failure)?;
        if !response.status().is_success() {
            return Err(io::Error::other(format!(
                "Isolated HTTP returned status {}",
                response.status().as_u16()
            )));
        }
        let mut content = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(crate::network::failure)? {
            let available = limit.saturating_sub(content.len());
            content.extend_from_slice(&chunk[..chunk.len().min(available)]);
            if chunk.len() > available {
                let html = String::from_utf8_lossy(&content);
                let mut cut = limit.min(html.len());
                while !html.is_char_boundary(cut) {
                    cut -= 1;
                }
                return Ok((html[..cut].to_owned(), true));
            }
        }
        let html = String::from_utf8(content).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Isolated HTTP requires UTF-8 HTML",
            )
        })?;
        Ok((html, false))
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Isolated HTTP deadline expired"))?
}
