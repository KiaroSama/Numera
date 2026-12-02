//! Execute the production installer and exercise its persisted runtime in fresh Managers.
use super::{Fixture, candidate_command, execute_within, request_within, with_server};
use crate::ci::{self, Result, fail};
use numera_core::{ownership::resources::redact_diagnostics, runtime_log::RuntimeLog};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

#[path = "acceptance_scrapling_site.rs"]
mod site;
#[path = "acceptance_scrapling_ui.rs"]
mod ui;

const TOKEN: &str = "native-parser-acceptance-only";
const STATUS: &str = "/api/integrations/scrapling/status";
const SELECTOR: &str = "p.selected::text";

fn require(condition: bool, message: &'static str) -> Result<()> {
    if condition { Ok(()) } else { fail(message) }
}

fn phase(report: &mut Value, log: &RuntimeLog, name: &'static str) {
    report["phase"] = name.into();
    log.event("INFO", "parser-live", name);
}

fn cli(candidate: &Path, root: &Path, args: &[&str], budget: Duration) -> Result<Value> {
    let captured = execute_within(candidate_command(candidate, root).args(args), None, budget)?;
    require(captured.exit == 0, "Production parser CLI command failed")?;
    ci::decode(captured.stdout.as_bytes())
}

pub fn runtime_identity(status: &Value) -> Result<Value> {
    let provenance = &status["provenance"]["manifest"];
    require(
        status["available"] == true
            && status["health"] == "healthy"
            && status["provenance"]["state"] == "recorded"
            && status["generation"]
                .as_str()
                .is_some_and(|value| value.starts_with("gen-") && value.len() == 36)
            && provenance["worker_sha256"]
                == ci::sha(include_bytes!(
                    "../../../engine-rust/src/integrations/scrapling_worker.py"
                ))
            && provenance["requirements_sha256"]
                == ci::sha(include_bytes!(
                    "../../../engine-rust/requirements/scrapling-parser/requirements.txt"
                ))
            && provenance["dependencies"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty())
            && provenance["scrapling_version"] == status["version"],
        "Installed parser did not reopen with healthy exact-source provenance",
    )?;
    Ok(
        json!({"version":status["version"],"generation":status["generation"],"provenance":provenance}),
    )
}

fn diagnostic_summary(text: &str, limit: usize) -> String {
    redact_diagnostics(&text.replace(TOKEN, "[REDACTED]"))
        .chars()
        .take(limit)
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

fn api(port: u16, method: &str, path: &str, body: Option<&Value>) -> Result<Value> {
    let response = request_within(
        port,
        method,
        path,
        Some(TOKEN),
        body,
        Duration::from_secs(60),
    )?;
    if response.status != 200 {
        let detail = response.body.get("detail");
        let detail = match detail {
            Some(Value::String(text)) => text.clone(),
            Some(value) => value.to_string(),
            None => "no error detail".to_owned(),
        };
        let detail = diagnostic_summary(&detail, 300);
        return fail(format!(
            "Native parser acceptance {method} {path} returned HTTP {}: {detail}",
            response.status
        ));
    }
    Ok(response.body)
}

fn extract(port: u16, profile: &str, origin: &str, page: Option<&str>) -> Result<Value> {
    api(
        port,
        "POST",
        "/api/integrations/scrapling/extract",
        Some(&json!({
            "profile_id":profile,"origin":origin,"page_ref":page,"mode":"owned_html",
            "selectors":[SELECTOR],"deadline_ms":10_000,"max_bytes":16_384,
        })),
    )
}

fn selected(result: &Value, identity: &Value, page: &str, marker: &str) -> Result<()> {
    require(
        result["status"] == "succeeded"
            && result["rows"] == json!([[marker]])
            && result["page_ref"] == page
            && result["runtime_generation"] == identity["generation"]
            && result["runtime_version"] == identity["version"]
            && result["truncated"] == false
            && result["session_generation"]
                .as_u64()
                .is_some_and(|generation| generation > 0),
        "Real parser extraction did not preserve the selected native page and runtime identity",
    )
}

fn refused(result: &Value, code: &str) -> Result<()> {
    require(
        result["status"] != "succeeded"
            && result["failure_code"] == code
            && result["rows"] == json!([]),
        "Native selected-page refusal returned the wrong outcome",
    )
}

fn page(port: u16, profile: &str, origin: &str, title: &str) -> Result<String> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let response = api(port, "GET", &format!("/api/profiles/{profile}/pages"), None)?;
        let matches = response["pages"]
            .as_array()
            .ok_or("Native page list missing")?
            .iter()
            .filter(|page| page["origin"] == origin && page["title"] == title)
            .collect::<Vec<_>>();
        if matches.len() == 1 {
            return matches[0]["page_ref"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| "Native page reference missing".into());
        }
        require(matches.len() < 2, "Native marker page is ambiguous")?;
        if Instant::now() >= deadline {
            return fail("Native marker page did not become ready");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn navigate(port: u16, profile: &str, url: &str) -> Result<()> {
    let response = api(
        port,
        "POST",
        &format!("/api/profiles/{profile}/page/navigate"),
        Some(&json!({"url":url,"timeout_ms":10_000})),
    )?;
    require(
        response["result"]["navigated"] == true,
        "Native QA page did not navigate",
    )
}

fn wait_run(port: u16, run: &str, expected: &str) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let response = api(port, "GET", "/api/workflows/runs", None)?;
        let row = response["runs"]
            .as_array()
            .ok_or("Workflow history missing")?
            .iter()
            .find(|row| row["run_id"] == run)
            .ok_or("Accepted workflow run disappeared")?;
        if row["status"] == "completed" {
            require(
                row["outcome"] == expected && row["artifacts"] == json!([]),
                "Background workflow outcome or content-free history was incorrect",
            )?;
            return Ok(row.clone());
        }
        if Instant::now() >= deadline {
            return fail("Native parser workflow did not finish within its budget");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn retained(port: u16, run: &str, identity: &Value, page: &str) -> Result<Value> {
    let result = api(
        port,
        "GET",
        &format!("/api/workflows/runs/{run}/results"),
        None,
    )?;
    let artifacts = result["artifacts"]
        .as_array()
        .ok_or("Retained workflow artifacts missing")?;
    require(
        artifacts.len() == 1 && result["workflow_revision"] == 1 && result["expired"] == false,
        "Native workflow retained-result contract differed",
    )?;
    selected(
        &artifacts[0]["result"],
        identity,
        page,
        "native-parser-marker-a",
    )?;
    require(
        artifacts[0]["workflow_revision"] == 1
            && artifacts[0]["runtime_generation"] == identity["generation"]
            && artifacts[0]["page_ref"] == page,
        "Retained workflow result lost provenance",
    )?;
    let exported = api(
        port,
        "POST",
        &format!("/api/workflows/runs/{run}/export"),
        Some(&json!({"format":"json"})),
    )?;
    let content = exported["content"]
        .as_str()
        .ok_or("Workflow JSON export missing")?;
    require(
        ci::decode(content.as_bytes())? == result["artifacts"],
        "Workflow JSON export differs from retained results",
    )?;
    let mcp = api(
        port,
        "POST",
        "/api/mcp",
        Some(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":"workflow_results","arguments":{"run_id":run}}})),
    )?;
    require(
        mcp["result"]["structuredContent"] == result && mcp["result"]["isError"] == false,
        "Native HTTP MCP retained results differ from the API",
    )?;
    Ok(result)
}

struct Completed {
    profile: String,
    page: String,
    run: String,
    retained: Value,
    history: Value,
    ui: Option<Value>,
}

fn create_running(port: u16, backend: &str, name: &str, urls: &str) -> Result<String> {
    let profile = api(
        port,
        "POST",
        "/api/profiles",
        Some(&json!({
            "name":name,"engine":backend,"startupUrls":urls,
        })),
    )?;
    let profile = profile["id"]
        .as_str()
        .ok_or("Native parser profile missing")?
        .to_owned();
    let launch = api(
        port,
        "POST",
        &format!("/api/profiles/{profile}/launch"),
        Some(&json!({"headless":true})),
    )?;
    require(
        launch["status"] == "running",
        "Native parser profile did not launch",
    )?;
    Ok(profile)
}

fn first_manager(
    candidate: &Path,
    root: &Path,
    backend: &str,
    identity: &Value,
    site: &site::Site,
    other: &site::Site,
) -> Result<Completed> {
    with_server(candidate, root, TOKEN, |port| {
        require(
            runtime_identity(&api(port, "GET", STATUS, None)?)? == *identity,
            "Fresh Manager changed the installed runtime identity",
        )?;
        let profile = create_running(
            port,
            backend,
            "Native parser acceptance",
            &format!("{}\n{}", site.url("/a"), site.url("/b")),
        )?;
        let a = page(port, &profile, &site.origin(), "Native parser A")?;
        let b = page(port, &profile, &site.origin(), "Native parser B")?;
        require(a != b, "Different native pages shared one reference")?;
        selected(
            &extract(port, &profile, &site.origin(), Some(&a))?,
            identity,
            &a,
            "native-parser-marker-a",
        )?;
        selected(
            &extract(port, &profile, &site.origin(), Some(&b))?,
            identity,
            &b,
            "native-parser-marker-b",
        )?;
        refused(
            &extract(port, &profile, &site.origin(), None)?,
            "page_ambiguous",
        )?;
        refused(
            &extract(port, &profile, &other.origin(), Some(&b))?,
            "origin_denied",
        )?;
        let second = create_running(
            port,
            backend,
            "Other native parser profile",
            &site.url("/a"),
        )?;
        let other_page = page(port, &second, &site.origin(), "Native parser A")?;
        refused(
            &extract(port, &second, &site.origin(), Some(&a))?,
            "session_stale",
        )?;
        let (failed_page, failed_code) = if backend == "playwright" {
            navigate(port, &profile, &site.url("/c"))?;
            let selected_qa = page(port, &profile, &site.origin(), "Native parser QA")?;
            let clicked = api(
                port,
                "POST",
                &format!("/api/profiles/{profile}/page/click"),
                Some(&json!({"selector":"#leave-origin","timeout_ms":10_000})),
            )?;
            require(
                clicked["result"]["clicked"] == true,
                "Native selected page did not navigate away",
            )?;
            refused(
                &extract(port, &profile, &site.origin(), Some(&selected_qa))?,
                "origin_denied",
            )?;
            navigate(port, &profile, &site.url("/c"))?;
            require(
                page(port, &profile, &site.origin(), "Native parser QA")? == selected_qa,
                "Origin-changing navigation unexpectedly replaced the selected page",
            )?;
            selected(
                &extract(port, &profile, &site.origin(), Some(&selected_qa))?,
                identity,
                &selected_qa,
                "native-parser-marker-c",
            )?;
            navigate(port, &profile, &other.url("/c"))?;
            refused(
                &extract(port, &profile, &site.origin(), Some(&selected_qa))?,
                "page_closed",
            )?;
            (selected_qa, "page_closed")
        } else {
            // QA interaction is intentionally restricted to plain Playwright.
            // Other adapters still reject a reference from a real wrong profile.
            (other_page, "session_stale")
        };

        api(
            port,
            "POST",
            "/api/workflows",
            Some(
                &json!({"id":"native-parser", "name":"Native parser acceptance",
            "schema_version":1,"revision":1,"mode":"extract","retain_results":true,
            "profile_ids":[profile],"origins":[site.origin()],"steps":[{"origin":site.origin(),"selector":SELECTOR}]}),
            ),
        )?;
        let start = api(
            port,
            "POST",
            "/api/workflows/native-parser/run",
            Some(&json!({
                "background":true,"page_bindings":{(profile.clone()):a},
            })),
        )?;
        let run = start["run_id"]
            .as_str()
            .ok_or("Background workflow ID missing")?
            .to_owned();
        wait_run(port, &run, "succeeded")?;
        let retained = retained(port, &run, identity, &a)?;

        selected(
            &extract(port, &profile, &site.origin(), Some(&a))?,
            identity,
            &a,
            "native-parser-marker-a",
        )?;
        let failed = api(
            port,
            "POST",
            "/api/workflows/native-parser/run",
            Some(&json!({
                "background":true,"page_bindings":{(profile.clone()):failed_page},
            })),
        )?;
        let failed = failed["run_id"]
            .as_str()
            .ok_or("Failed workflow ID missing")?;
        let failure = wait_run(port, failed, "failed")?;
        require(
            failure["per_profile_results"][0]["steps"][0]["failure_code"] == failed_code,
            "Failed workflow lost its actionable page failure",
        )?;
        api(port, "POST", &format!("/api/profiles/{second}/stop"), None)?;
        let ui = if backend == "playwright" {
            Some(ui::exercise(port, &profile, &site.origin(), identity, &a)?)
        } else {
            None
        };
        let history = api(port, "GET", "/api/workflows/runs", None)?;
        let mcp_history = api(
            port,
            "POST",
            "/api/mcp",
            Some(&json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{"name":"workflow_runs","arguments":{}}})),
        )?;
        require(
            mcp_history["result"]["structuredContent"] == history
                && mcp_history["result"]["isError"] == false,
            "HTTP MCP lost successful or failed workflow history",
        )?;
        require(
            !history.to_string().contains("native-parser-marker"),
            "Workflow history exposed selected page content",
        )?;
        api(port, "POST", &format!("/api/profiles/{profile}/stop"), None)?;
        Ok(Completed {
            profile,
            page: a,
            run,
            retained,
            history,
            ui,
        })
    })
}

fn exercise(
    candidate: &Path,
    root: &Path,
    backend: &str,
    report: &mut Value,
    log: &RuntimeLog,
) -> Result<()> {
    phase(report, log, "production-install");
    let installed = cli(
        candidate,
        root,
        &["scrapling", "update", "apply", "--json"],
        Duration::from_secs(300),
    )?;
    report["installation"] = json!({"health":installed["health"],"available":installed["available"],
        "progress":installed["progress"],"compatibility_reason":installed["compatibility_reason"],
        "latest_upstream_version":installed["latest_upstream_version"]});
    let identity = runtime_identity(&installed)?;
    report["runtime"] = identity.clone();
    phase(report, log, "fresh-cli-reload");
    let fresh = cli(
        candidate,
        root,
        &["scrapling", "status", "--json"],
        Duration::from_secs(30),
    )?;
    require(
        runtime_identity(&fresh)? == identity,
        "A new CLI process could not reopen the installed runtime",
    )?;
    let site = site::Site::new()?;
    let other = site::Site::new()?;
    phase(report, log, "fresh-manager-native-pages-and-workflows");
    let completed = first_manager(candidate, root, backend, &identity, &site, &other)?;
    report["dashboard"] = completed.ui.clone().unwrap_or_else(|| json!({
        "status":"not_exercised","reason":"QA interaction is deliberately limited to plain Playwright; this backend exercises the actual parser and API transports"}));
    phase(report, log, "fresh-cli-retained-results");
    let results = cli(
        candidate,
        root,
        &["workflow", "results", &completed.run, "--json"],
        Duration::from_secs(30),
    )?;
    require(
        results == completed.retained,
        "Fresh CLI lost retained native workflow results",
    )?;
    require(
        cli(
            candidate,
            root,
            &["workflow", "runs", "--json"],
            Duration::from_secs(30),
        )? == completed.history,
        "Fresh CLI lost successful or failed workflow history",
    )?;
    phase(report, log, "manager-restart");
    with_server(candidate, root, TOKEN, |port| {
        require(
            runtime_identity(&api(port, "GET", STATUS, None)?)? == identity,
            "Restarted Manager could not reopen the installed parser",
        )?;
        require(
            api(port, "GET", "/api/workflows/runs", None)? == completed.history,
            "Manager restart changed or resubmitted workflow history",
        )?;
        require(
            retained(port, &completed.run, &identity, &completed.page)? == completed.retained,
            "Manager restart changed retained selected results",
        )?;
        api(
            port,
            "POST",
            &format!("/api/profiles/{}/launch", completed.profile),
            Some(&json!({"headless":true})),
        )?;
        let current = page(port, &completed.profile, &site.origin(), "Native parser A")?;
        require(
            current != completed.page,
            "Manager restart reused an ephemeral page reference",
        )?;
        let fresh = extract(port, &completed.profile, &site.origin(), Some(&current))?;
        selected(&fresh, &identity, &current, "native-parser-marker-a")?;
        // Numeric generations are local to one Manager; a fresh scope nonce
        // still refuses an old page when the restarted counter repeats.
        let old_generation = &completed.retained["artifacts"][0]["result"]["session_generation"];
        let refusal = if fresh["session_generation"] == *old_generation {
            "page_unauthorized"
        } else {
            "session_stale"
        };
        refused(
            &extract(
                port,
                &completed.profile,
                &site.origin(),
                Some(&completed.page),
            )?,
            refusal,
        )?;
        if let Some(ui) = &completed.ui {
            ui::restart(port, &completed.profile, &identity, ui)?;
            report["dashboard"]["restart"] = "passed".into();
        }
        api(
            port,
            "POST",
            &format!("/api/profiles/{}/stop", completed.profile),
            None,
        )?;
        Ok(())
    })?;
    site.finish()?;
    other.finish()?;
    report["checks"] = json!([
        "production_installer",
        "new_cli_process_runtime_reload",
        "fresh_manager_runtime_reload",
        "two_native_pages_exact_parser_values",
        "ambiguous_page_refusal",
        "denied_origin_refusal",
        "wrong_profile_refusal",
        "browser_survives_parser_exit",
        "background_workflow_success_and_typed_failure",
        "retained_api_cli_mcp_and_export",
        "content_free_history",
        "restart_no_resubmit_and_retained_results",
        "stale_session_refusal",
        "restart_native_page_extraction"
    ]);
    if backend == "playwright" {
        report["checks"]
            .as_array_mut()
            .ok_or("Parser acceptance checks missing")?
            .extend([
                json!("selected_page_origin_changing_navigation"),
                json!("closed_selected_page_refusal"),
                json!("actual_headless_wasm_dashboard_against_manager"),
                json!("dashboard_status_and_retained_results_after_restart"),
            ]);
    } else {
        report["not_exercised"] = json!({"selected_page_origin_changing_navigation":"Existing QA interaction policy is plain-Playwright only",
            "closed_selected_page_refusal":"Existing QA interaction policy is plain-Playwright only"});
    }
    Ok(())
}

pub fn run(candidate: &Path, path: &Path, backend: &str, receipt: &Path) -> Result<()> {
    require(
        ["playwright", "patchright", "camoufox", "cloak"].contains(&backend),
        "Unknown parser live backend",
    )?;
    ci::regular(candidate, false)?;
    let fixture = Fixture::create(path)?;
    let root = fixture.path().join("data");
    fs::create_dir(&root)?;
    let parent = receipt
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let log = RuntimeLog::new(&parent.join("parser-live-logs"), "parser-live");
    let source = ci::git(&ci::root(), &["rev-parse", "HEAD"])?;
    let source = std::str::from_utf8(&source)?.trim();
    require(ci::canonical_sha(source), "Parser live source SHA missing")?;
    let mut report = json!({"schema":1,"source_sha":source,"backend":backend,"platform":std::env::consts::OS,
        "candidate_sha256":ci::digest(candidate)?,"status":"running","phase":"start","checks":[],
        "desktop_webview":"not_exercised","cdp_fetcher":"not_exercised"});
    fs::write(receipt, serde_json::to_vec_pretty(&report)?)?;
    let result = exercise(candidate, &root, backend, &mut report, &log);
    if result.is_ok() {
        phase(&mut report, &log, "owned-fixture-cleanup");
    }
    let result = fixture.finish(result);
    report["status"] = if result.is_ok() { "passed" } else { "failed" }.into();
    fs::write(receipt, serde_json::to_vec_pretty(&report)?)?;
    log.event(
        if result.is_ok() { "INFO" } else { "ERROR" },
        "parser-live",
        if result.is_ok() {
            "Production parser native acceptance passed"
        } else {
            "Production parser native acceptance failed; inspect the phase receipt"
        },
    );
    result
}
