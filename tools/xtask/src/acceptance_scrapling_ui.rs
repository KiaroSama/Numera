//! Drive the built WASM dashboard against the real Manager through existing QA controls.
use super::{TOKEN, api, navigate, require, retained, wait_run};
use crate::ci::{self, Result, fail};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

fn literal(value: &str) -> Result<String> {
    Ok(serde_json::to_string(value)?)
}

fn evaluate(port: u16, profile: &str, body: &str) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let input = json!({"expression":format!("() => {{ {body} }}"),"timeout_ms":2_000});
    loop {
        let response = super::super::request_within(
            port,
            "POST",
            &format!("/api/profiles/{profile}/page/eval"),
            Some(TOKEN),
            Some(&input),
            Duration::from_secs(5),
        )?;
        if response.status == 409 && Instant::now() < deadline {
            // A parser can temporarily own this same adapter. A rejected
            // admission did not execute the DOM action and is safe to retry.
            std::thread::sleep(Duration::from_millis(25));
            continue;
        }
        require(response.status == 200, "Actual dashboard DOM action failed")?;
        return response.body["result"]
            .get("value")
            .cloned()
            .ok_or_else(|| "Actual dashboard DOM action returned no value".into());
    }
}

fn until(port: u16, profile: &str, condition: &str, label: &'static str) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if evaluate(port, profile, &format!("return Boolean({condition});"))? == true {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return fail(format!("Actual dashboard did not complete {label}"));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn click(port: u16, profile: &str, selector: &str) -> Result<()> {
    let selector = literal(selector)?;
    until(
        port,
        profile,
        &format!(
            "document.querySelector({selector}) && !document.querySelector({selector}).disabled"
        ),
        "an enabled action",
    )?;
    require(
        evaluate(
            port,
            profile,
            &format!(
                "const element = document.querySelector({selector}); if (!element || element.disabled) return false; element.click(); return true;"
            ),
        )? == true,
        "Actual dashboard action became unavailable",
    )
}

fn input(port: u16, profile: &str, selector: &str, value: &str) -> Result<()> {
    let selector = literal(selector)?;
    let value = literal(value)?;
    until(
        port,
        profile,
        &format!(
            "document.querySelector({selector}) && !document.querySelector({selector}).disabled"
        ),
        "an enabled input",
    )?;
    require(
        evaluate(
            port,
            profile,
            &format!(
                "const element = document.querySelector({selector}); if (!element || element.disabled) return false; element.value = {value}; element.dispatchEvent(new Event(element instanceof HTMLSelectElement ? 'change' : 'input', {{bubbles:true}})); return true;"
            ),
        )? == true,
        "Actual dashboard input became unavailable",
    )
}

fn boot(port: u16, profile: &str) -> Result<()> {
    navigate(port, profile, &format!("http://127.0.0.1:{port}/"))?;
    until(
        port,
        profile,
        "document.querySelector('#form-token') || document.querySelector('.ps-side-foot.live')",
        "WASM startup",
    )?;
    if evaluate(
        port,
        profile,
        "return Boolean(document.querySelector('#form-token'));",
    )? == true
    {
        input(port, profile, "#form-token", TOKEN)?;
        click(port, profile, "[data-action=unlock]")?;
    }
    until(
        port,
        profile,
        "document.querySelector('.ps-side-foot.live')",
        "authenticated startup",
    )
}

fn run_ids(port: u16) -> Result<BTreeSet<String>> {
    api(port, "GET", "/api/workflows/runs", None)?["runs"]
        .as_array()
        .ok_or("Workflow history missing")?
        .iter()
        .map(|run| {
            run["run_id"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| "Workflow ID missing".into())
        })
        .collect()
}

fn run(port: u16, profile: &str, page: &str, outcome: &str) -> Result<String> {
    input(port, profile, "select[data-field^=run_page_]", page)?;
    let before = run_ids(port)?;
    click(
        port,
        profile,
        "[data-action=workflow-run][data-id=native-parser]",
    )?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let run = loop {
        let after = run_ids(port)?;
        let new = after.difference(&before).collect::<Vec<_>>();
        require(
            new.len() <= 1,
            "One dashboard action submitted duplicate workflow runs",
        )?;
        if let Some(run) = new.first() {
            break (*run).clone();
        }
        if Instant::now() >= deadline {
            return fail("Dashboard workflow action did not reach the actual Manager");
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    wait_run(port, &run, outcome)?;
    click(port, profile, "[data-action=workflow-refresh]")?;
    until(
        port,
        profile,
        &format!("document.body.innerText.includes({})", literal(&run)?),
        "workflow completion rendering",
    )?;
    Ok(run)
}

fn preview(port: u16, profile: &str, run: &str, identity: &Value, page: &str) -> Result<()> {
    let selector = format!("[data-action=workflow-results][data-id='{run}']");
    click(port, profile, &selector)?;
    let selector = literal(&selector)?;
    let marker = literal("native-parser-marker-a")?;
    let generation = literal(
        identity["generation"]
            .as_str()
            .ok_or("Runtime generation missing")?,
    )?;
    let page = literal(page)?;
    until(
        port,
        profile,
        &format!(
            "(() => {{ const action = document.querySelector({selector}); const result = action && action.closest('li').querySelector('section.ps-workflow-artifacts'); const text = result && result.innerText; return text && text.includes({marker}) && text.includes({generation}) && text.includes({page}); }})()"
        ),
        "visible retained values and provenance",
    )
}

fn visible_failure(port: u16, profile: &str, run: &str) -> Result<()> {
    let selector = literal(&format!("[data-action=workflow-results][data-id='{run}']"))?;
    until(
        port,
        profile,
        &format!("document.querySelector({selector})"),
        "failed workflow history",
    )?;
    require(
        evaluate(
            port,
            profile,
            &format!(
                "const row = document.querySelector({selector}).closest('li'); for (const summary of row.querySelectorAll('details > summary')) {{ if (!summary.parentElement.open) summary.click(); }} return true;"
            ),
        )? == true,
        "Actual failed workflow details did not expand",
    )?;
    until(
        port,
        profile,
        &format!(
            "document.querySelector({selector}).closest('li').innerText.includes('page_ambiguous')"
        ),
        "visible typed workflow failure",
    )
}

fn exports(port: u16, profile: &str, run: &str, expected: &Value) -> Result<()> {
    // Observe real Blob bytes while preserving the browser's actual URL and
    // download path. The dashboard's fetch and Manager responses are untouched.
    evaluate(
        port,
        profile,
        "window.__numeraAcceptanceDownloads = []; window.__numeraAcceptanceCreateUrl = URL.createObjectURL; URL.createObjectURL = function(blob) { const url = window.__numeraAcceptanceCreateUrl.call(URL, blob); blob.text().then(text => window.__numeraAcceptanceDownloads.push({type:blob.type, text})); return url; }; return true;",
    )?;
    for (index, format, mime) in [(0, "json", "application/json"), (1, "csv", "text/csv")] {
        let api_export = api(
            port,
            "POST",
            &format!("/api/workflows/runs/{run}/export"),
            Some(&json!({"format":format})),
        )?;
        click(
            port,
            profile,
            &format!("[data-action=workflow-export-{format}][data-id='{run}']"),
        )?;
        until(
            port,
            profile,
            &format!(
                "window.__numeraAcceptanceDownloads.length === {}",
                index + 1
            ),
            "actual workflow export Blob",
        )?;
        let blob = evaluate(
            port,
            profile,
            &format!("return window.__numeraAcceptanceDownloads[{index}];"),
        )?;
        require(
            blob["type"] == mime && blob["text"] == api_export["content"],
            "Dashboard export bytes differ from the actual retained result",
        )?;
        if format == "json" {
            require(
                ci::decode(
                    blob["text"]
                        .as_str()
                        .ok_or("Dashboard JSON Blob missing")?
                        .as_bytes(),
                )? == expected["artifacts"],
                "Dashboard JSON export lost the selected native page result",
            )?;
        }
    }
    evaluate(
        port,
        profile,
        "URL.createObjectURL = window.__numeraAcceptanceCreateUrl; delete window.__numeraAcceptanceCreateUrl; delete window.__numeraAcceptanceDownloads; return true;",
    )?;
    Ok(())
}

pub(super) fn exercise(
    port: u16,
    profile: &str,
    origin: &str,
    identity: &Value,
    page: &str,
) -> Result<Value> {
    boot(port, profile)?;
    click(port, profile, "[data-action=nav][data-id=engines]")?;
    until(
        port,
        profile,
        "document.body.innerText.includes('healthy')",
        "installed runtime status",
    )?;
    input(port, profile, "#parity-extract_profile", profile)?;
    click(
        port,
        profile,
        &format!("[data-action=parity-pages][data-id='{profile}']"),
    )?;
    until(
        port,
        profile,
        &format!(
            "Array.from(document.querySelectorAll('#parity-extract_page option')).some(option => option.value === {})",
            literal(page)?
        ),
        "owned-page choices",
    )?;
    input(port, profile, "#parity-extract_page", page)?;
    input(port, profile, "#parity-extract_origin", origin)?;
    input(port, profile, "#parity-extract_selector", super::SELECTOR)?;
    click(port, profile, "[data-action=scrapling-extract]")?;
    let generation = literal(
        identity["generation"]
            .as_str()
            .ok_or("Runtime generation missing")?,
    )?;
    let selected = literal(page)?;
    until(
        port,
        profile,
        &format!(
            "document.body.innerText.includes('Extraction preview') && document.body.innerText.includes('native-parser-marker-a') && document.body.innerText.includes({generation}) && document.body.innerText.includes({selected})"
        ),
        "visible real parser preview",
    )?;

    click(port, profile, "[data-action=nav][data-id=workflows]")?;
    click(
        port,
        profile,
        &format!("[data-action=parity-pages][data-id='{profile}']"),
    )?;
    let succeeded = run(port, profile, page, "succeeded")?;
    let result = retained(port, &succeeded, identity, page)?;
    preview(port, profile, &succeeded, identity, page)?;
    exports(port, profile, &succeeded, &result)?;
    let failed = run(port, profile, "", "failed")?;
    let failure = wait_run(port, &failed, "failed")?;
    require(
        failure["per_profile_results"][0]["steps"][0]["failure_code"] == "page_ambiguous",
        "Unbound dashboard workflow did not report actual native page ambiguity",
    )?;
    visible_failure(port, profile, &failed)?;
    Ok(
        json!({"status":"passed","kind":"headless_native_browser_wasm_dom","fetch":"real_manager_http",
        "succeeded_run":succeeded,"failed_run":failed,"selected_page":page,"runtime_generation":identity["generation"],
        "checks":["actual_dashboard_authentication","healthy_installed_status","owned_page_selector","exact_extraction_preview",
            "successful_workflow_submission","retained_values_and_provenance","actual_json_csv_download_blobs",
            "failed_workflow_submission","visible_typed_page_ambiguity"]}),
    )
}

pub(super) fn restart(port: u16, profile: &str, identity: &Value, receipt: &Value) -> Result<()> {
    boot(port, profile)?;
    click(port, profile, "[data-action=nav][data-id=engines]")?;
    until(
        port,
        profile,
        "document.body.innerText.includes('healthy')",
        "restarted installed runtime status",
    )?;
    click(port, profile, "[data-action=nav][data-id=workflows]")?;
    let run = receipt["succeeded_run"]
        .as_str()
        .ok_or("UI workflow receipt missing")?;
    let page = receipt["selected_page"]
        .as_str()
        .ok_or("UI selected-page receipt missing")?;
    retained(port, run, identity, page)?;
    preview(port, profile, run, identity, page)?;
    visible_failure(
        port,
        profile,
        receipt["failed_run"]
            .as_str()
            .ok_or("UI failure receipt missing")?,
    )
}
