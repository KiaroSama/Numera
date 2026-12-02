//! Isolated parsing and origin-checked snapshots from explicitly selected owned pages.
use super::{
    scrapling_updates::{self, Runtime},
    worker_protocol::{
        ExtractMode, ExtractRequest, ExtractResult, ExtractStatus, Failure, MAX_OUTPUT,
        ParserRequest, SCHEMA_VERSION,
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
    use super::worker_protocol::{CdpRequest, safe_base_url};
    let authorized = request.validate()?;
    let origin = authorized.origin().ascii_serialization();
    let job_id = request.job_id.take().map_or_else(super::id, Ok)?;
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
        runtime_generation: None,
        page_ref: None,
        session_generation: None,
        links: vec![],
        failure_code: None,
    };
    if cancelled() {
        result.status = ExtractStatus::Cancelled;
        return Ok(result);
    }
    let cdp = request.mode == ExtractMode::CdpAttach;
    let end = Instant::now() + Duration::from_millis(request.deadline_ms);
    let mut page = serde_json::Value::Null;
    if let Some(id) = request.profile_id.as_deref() {
        if cdp
            && browser
                .repo
                .materialize(id, crate::native_entry::now()?)?
                .is_some_and(|profile| profile.engine == "camoufox" || profile.engine == "firefox")
        {
            return Ok(failed(result, Failure::CdpUnsupported));
        }
        match browser.extraction_page(
            id,
            &origin,
            request.page_ref.as_deref(),
            request.max_bytes,
            end.saturating_duration_since(Instant::now())
                .min(Duration::from_secs(10)),
            cdp,
        ) {
            Ok(snapshot) => page = snapshot,
            Err(error) => return Ok(failed(result, Failure::from_io(&error))),
        }
        result.page_ref = page["page_ref"].as_str().map(str::to_owned);
        result.session_generation = page["session_generation"].as_u64();
    }
    let runtime = match scrapling_updates::active(root) {
        Ok(Some(runtime)) => runtime,
        _ => {
            return Ok(failed(
                result,
                if cdp {
                    Failure::CdpRuntimeMissing
                } else {
                    Failure::RuntimeInvalid
                },
            ));
        }
    };
    if cdp && !runtime.fetchers_available() {
        return Ok(failed(result, Failure::CdpRuntimeMissing));
    }
    let locks = (0..4)
        .map(|slot| DataLock::for_file(&root.join(format!("scrapling/slot-{slot}"))))
        .collect::<io::Result<Vec<_>>>()?;
    let Some(_slot) = locks
        .iter()
        .find_map(|lock| lock.acquire(Duration::ZERO).ok())
    else {
        return Ok(failed(result, Failure::ProfileBusy));
    };
    let mut base = request
        .base_url
        .as_deref()
        .or_else(|| page["base_url"].as_str())
        .and_then(|text| safe_base_url(text, &authorized));
    let (html, truncated) = if request.mode == ExtractMode::HttpIsolated {
        let url = request
            .url
            .as_deref()
            .and_then(|url| reqwest::Url::parse(url).ok())
            .filter(|url| {
                url.origin() == authorized.origin()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.fragment().is_none()
            });
        let Some(url) = url else {
            return Ok(failed(result, Failure::OriginDenied));
        };
        if base.is_none() {
            base = safe_base_url(url.as_str(), &authorized);
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        match rt.block_on(isolated_html(
            url,
            end.saturating_duration_since(Instant::now()),
            request.max_bytes,
        )) {
            Ok(html) => html,
            Err(error) => return Ok(failed(result, Failure::from_io(&error))),
        }
    } else {
        (
            page["html"].as_str().unwrap_or("").into(),
            page["truncated"] == true,
        )
    };
    result.runtime_version = Some(runtime.version.clone());
    result.runtime_generation = Some(runtime.generation.clone());
    result.truncated = truncated;
    let input = ParserRequest {
        schema_version: SCHEMA_VERSION,
        job_id: &result.job_id,
        html_snapshot: &html,
        base_url: base.as_ref().map(reqwest::Url::as_str),
        extract_links: request.extract_links,
        adaptive: request.adaptive,
        cdp: if cdp {
            Some(CdpRequest {
                endpoint: page["cdp_endpoint"]
                    .as_str()
                    .ok_or_else(|| Failure::CdpUnavailable.io())?,
                target: page["target_id"]
                    .as_str()
                    .ok_or_else(|| Failure::CdpUnavailable.io())?,
                origin: &origin,
                new_context: request.new_context.unwrap_or(false),
                html_limit: request.max_bytes,
            })
        } else {
            None
        },
        selectors: &request.selectors,
        max_bytes: request.max_bytes.min(MAX_OUTPUT),
        truncated,
    };
    let mut parse = || {
        parse(
            &runtime,
            &input,
            end.saturating_duration_since(Instant::now()),
            &mut cancelled,
        )
    };
    let parsed = if cdp {
        let id = request
            .profile_id
            .as_deref()
            .ok_or_else(|| Failure::SessionMissing.io())?;
        let reference = page["page_ref"]
            .as_str()
            .ok_or_else(|| Failure::PageStale.io())?;
        browser
            .sessions
            .with_owned_page_details(id, |adapter, _| {
                adapter.verify_page_scope(reference)?;
                parse()
            })
            .and_then(|result| result.ok_or_else(|| Failure::SessionMissing.io()))
    } else {
        parse()
    };
    match parsed {
        Ok(mut response) => {
            response.page_ref = result.page_ref;
            response.session_generation = result.session_generation;
            response.runtime_generation = result.runtime_generation;
            Ok(response)
        }
        Err(error) if error.kind() == io::ErrorKind::Interrupted || cancelled() => {
            result.status = ExtractStatus::Cancelled;
            Ok(result)
        }
        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
            Ok(failed(result, Failure::Timeout))
        }
        Err(error)
            if cdp
                && matches!(
                    error.kind(),
                    io::ErrorKind::InvalidInput | io::ErrorKind::WouldBlock
                ) =>
        {
            Ok(failed(result, Failure::from_io(&error)))
        }
        Err(_) => {
            if !cdp {
                scrapling_updates::rollback(root, &runtime)?;
            }
            let mut result = failed(result, Failure::RuntimeInvalid);
            result.status = ExtractStatus::OutcomeUnknown;
            Ok(result)
        }
    }
}

fn failed(mut result: ExtractResult, failure: super::worker_protocol::Failure) -> ExtractResult {
    result.status = if failure == Failure::Timeout {
        ExtractStatus::OutcomeUnknown
    } else {
        ExtractStatus::Failed
    };
    result.failure_code = Some(failure);
    result.warnings.push(failure.to_string());
    result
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
    let mut command = python(&runtime.python);
    if input.cdp.is_some()
        && let Some(path) = std::env::var_os("SCRAPLING_EXECUTABLE_PATH")
    {
        let path = Path::new(&path);
        if !path.is_absolute() || !path.is_file() {
            return Err(super::worker_protocol::Failure::CdpUnavailable.io());
        }
        command.env("SCRAPLING_EXECUTABLE_PATH", path);
    }
    let output = capture::run_controlled(
        command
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
        .chain(response.links.iter())
        .map(String::len)
        .sum::<usize>();
    if response.schema_version != SCHEMA_VERSION
        || response.job_id != input.job_id
        || response.runtime_version.as_deref() != Some(runtime.version.as_str())
        || !matches!(
            response.status,
            ExtractStatus::Succeeded | ExtractStatus::InvalidSelector | ExtractStatus::Failed
        )
        || (response.status == ExtractStatus::Failed
            && (input.cdp.is_none() || response.failure_code.is_none()))
        || response.links.len() > 128
        || (!input.extract_links && !response.links.is_empty())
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

fn isolated_destination(address: std::net::IpAddr) -> bool {
    // The retained global-address helper also classifies multicast as global.
    // An isolated HTTP connection requires a public unicast destination.
    let multicast = address.is_multicast()
        || match address {
            std::net::IpAddr::V6(ip) => ip.to_ipv4_mapped().is_some_and(|ip| ip.is_multicast()),
            std::net::IpAddr::V4(_) => false,
        };
    !multicast && crate::network::public_ip::is_global(address)
}

fn isolated_addresses(addresses: &[std::net::SocketAddr]) -> io::Result<()> {
    if addresses.is_empty() {
        return Err(Failure::HttpFetchFailed.io());
    }
    if addresses
        .iter()
        .any(|address| !isolated_destination(address.ip()))
    {
        return Err(Failure::HttpPolicyDenied.io());
    }
    Ok(())
}

fn isolated_fetch_failure(timed_out: bool) -> io::Error {
    // Never propagate transport messages: they may contain private URLs or data.
    if timed_out {
        Failure::Timeout
    } else {
        Failure::HttpFetchFailed
    }
    .io()
}

async fn isolated_html(
    url: reqwest::Url,
    budget: Duration,
    limit: usize,
) -> io::Result<(String, bool)> {
    if budget.is_zero() {
        return Err(Failure::Timeout.io());
    }
    tokio::time::timeout(budget, async move {
        let host = url
            .host_str()
            .ok_or_else(|| Failure::HttpPolicyDenied.io())?;
        let port = url
            .port_or_known_default()
            .ok_or_else(|| Failure::HttpPolicyDenied.io())?;
        let addresses: Vec<_> = tokio::net::lookup_host((host.trim_matches(['[', ']']), port))
            .await
            .map_err(|error| isolated_fetch_failure(error.kind() == io::ErrorKind::TimedOut))?
            .collect();
        isolated_addresses(&addresses)?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(host, &addresses)
            .timeout(budget)
            .build()
            .map_err(|error| isolated_fetch_failure(error.is_timeout()))?;
        let response = client
            .get(url)
            .send()
            .await
            .map_err(|error| isolated_fetch_failure(error.is_timeout()))?;
        isolated_response(response, limit).await
    })
    .await
    .map_err(|_| Failure::Timeout.io())?
}

async fn isolated_response(
    mut response: reqwest::Response,
    limit: usize,
) -> io::Result<(String, bool)> {
    if !response.status().is_success() {
        return Err(Failure::HttpFetchFailed.io());
    }
    let mut content = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| isolated_fetch_failure(error.is_timeout()))?
    {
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
    let html = String::from_utf8(content).map_err(|_| Failure::HttpFetchFailed.io())?;
    Ok((html, false))
}

#[cfg(test)]
mod isolated_http_tests {
    use super::*;

    #[test]
    fn isolated_destinations_exclude_multicast_without_changing_global_address_semantics()
    -> Result<(), Box<dyn std::error::Error>> {
        for address in [
            "224.0.0.1",
            "239.255.255.250",
            "ff02::1",
            "ff0e::1",
            "::ffff:224.0.0.1",
        ] {
            let address = address.parse()?;
            assert!(crate::network::public_ip::is_global(address));
            assert!(
                !isolated_destination(address),
                "Multicast is not an HTTP destination"
            );
        }
        for address in ["1.1.1.1", "2606:4700:4700::1111", "192.0.0.9"] {
            assert!(isolated_destination(address.parse()?));
        }
        Ok(())
    }

    #[test]
    fn expired_deadline_is_reported_before_destination_work()
    -> Result<(), Box<dyn std::error::Error>> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let error = runtime
            .block_on(isolated_html(
                reqwest::Url::parse("http://127.0.0.1/")?,
                Duration::ZERO,
                1024,
            ))
            .expect_err("An expired deadline cannot start a fetch");
        assert_eq!(Failure::from_io(&error), Failure::Timeout);
        Ok(())
    }

    #[test]
    fn private_destinations_report_policy_failure_without_disclosing_the_url()
    -> Result<(), Box<dyn std::error::Error>> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        for host in [
            "127.0.0.1",
            "10.42.1.2",
            "169.254.169.254",
            "192.168.1.2",
            "[::1]",
            "[::ffff:127.0.0.1]",
            "[fc00::1]",
            "[fe80::1]",
        ] {
            let url = reqwest::Url::parse(&format!(
                "http://{host}/private-document?token=synthetic-secret"
            ))?;
            let error = runtime
                .block_on(isolated_html(url, Duration::from_secs(1), 1024))
                .expect_err("A private address must be refused before an HTTP request");
            assert_eq!(
                serde_json::to_value(Failure::from_io(&error))?,
                "http_policy_denied",
                "Refusal for {host} was attributed to the runtime"
            );
            let message = error.to_string();
            assert!(message.len() <= 128);
            for sensitive in [host, "private-document", "synthetic-secret"] {
                assert!(!message.contains(sensitive));
            }
        }
        Ok(())
    }

    #[test]
    fn refused_loopback_destination_never_connects() -> Result<(), Box<dyn std::error::Error>> {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let url = reqwest::Url::parse(&format!("http://{}/", listener.local_addr()?))?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let error = runtime
            .block_on(isolated_html(url, Duration::from_secs(1), 1024))
            .expect_err("A live loopback listener is not an isolated HTTP destination");
        assert_eq!(
            serde_json::to_value(Failure::from_io(&error))?,
            "http_policy_denied"
        );
        assert_eq!(
            listener
                .accept()
                .expect_err("The refused endpoint received a connection")
                .kind(),
            io::ErrorKind::WouldBlock
        );
        Ok(())
    }

    #[test]
    fn empty_resolution_is_fetch_failure_and_mixed_addresses_are_denied()
    -> Result<(), Box<dyn std::error::Error>> {
        for (addresses, expected) in [
            (vec![], "http_fetch_failed"),
            (
                vec!["1.1.1.1:80".parse()?, "127.0.0.1:80".parse()?],
                "http_policy_denied",
            ),
        ] {
            let error =
                isolated_addresses(&addresses).expect_err("Unusable destinations must fail");
            assert_eq!(serde_json::to_value(Failure::from_io(&error))?, expected);
        }
        Ok(())
    }

    #[test]
    fn remote_status_and_encoding_failures_do_not_blame_the_parser()
    -> Result<(), Box<dyn std::error::Error>> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        for (status, body) in [
            (302, b"private-document".to_vec()),
            (503, b"synthetic-secret".to_vec()),
            (200, b"\xffprivate-document".to_vec()),
        ] {
            let response = axum::http::Response::builder().status(status)
                .header("location", "http://credential-user:credential-password@127.0.0.1/private-document?token=synthetic-secret")
                .body(body)?;
            let error = runtime
                .block_on(isolated_response(response.into(), 1024))
                .expect_err("Redirect, HTTP failure, or invalid UTF-8 must not reach the parser");
            assert_eq!(
                serde_json::to_value(Failure::from_io(&error))?,
                "http_fetch_failed"
            );
            let message = error.to_string();
            assert!(message.len() <= 128);
            for sensitive in [
                "private-document",
                "synthetic-secret",
                "credential-user",
                "credential-password",
            ] {
                assert!(!message.contains(sensitive));
            }
        }
        Ok(())
    }
}
