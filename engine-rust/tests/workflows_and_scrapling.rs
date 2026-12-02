#![cfg(feature = "test-support")]

use numera_core::{
    browser::workflows::{ProductStore, ProductWorkflowDefinition, WorkflowOutcome},
    integrations::{
        scrapling_updates::{RuntimeEntry, ScraplingManifest, testing::*},
        worker_protocol::{ExtractRequest, MAX_HTML, parse_origin},
    },
    storage::archive_paths::Staging,
};
use serde_json::json;
use std::{fs, io};

#[test]
fn workflow_timestamp_keeps_its_precision_across_json_read_paths() -> serde_json::Result<()> {
    let timestamp = 1_796_245_141.825_013_9_f64;
    let bytes = b"1796245141.8250139";
    let direct: f64 = serde_json::from_slice(bytes)?;
    let legacy: f64 = serde_json::from_value(serde_json::from_slice(bytes)?)?;
    assert_eq!(direct.to_bits(), timestamp.to_bits());
    assert_eq!(legacy.to_bits(), timestamp.to_bits());
    assert_eq!(serde_json::to_value(direct)?, serde_json::to_value(legacy)?);
    Ok(())
}

#[test]
fn aggregate_outcome_and_exit_codes_follow_observed_results() {
    use WorkflowOutcome::*;
    for (outcomes, expected, exit) in [
        (vec![Succeeded, Succeeded], Succeeded, 0),
        (vec![Failed, Failed], Failed, 1),
        (vec![Succeeded, Failed], Partial, 3),
        (vec![Succeeded, OutcomeUnknown], OutcomeUnknown, 4),
        (vec![OutcomeUnknown, Succeeded], OutcomeUnknown, 4),
        (vec![Failed, OutcomeUnknown], OutcomeUnknown, 4),
        (vec![Succeeded, Cancelled], Cancelled, 130),
        (vec![Cancelled, OutcomeUnknown], OutcomeUnknown, 4),
        (vec![OutcomeUnknown, Cancelled], OutcomeUnknown, 4),
        (
            vec![Succeeded, Cancelled, OutcomeUnknown],
            OutcomeUnknown,
            4,
        ),
    ] {
        let actual = WorkflowOutcome::aggregate(outcomes);
        assert_eq!(actual, expected);
        assert_eq!(actual.exit_code(), exit);
    }
    assert_eq!(
        WorkflowOutcome::io(&io::Error::from(io::ErrorKind::TimedOut)),
        OutcomeUnknown
    );
    assert_eq!(
        WorkflowOutcome::io(&io::Error::from(io::ErrorKind::UnexpectedEof)),
        OutcomeUnknown
    );
}

#[test]
fn definition_and_cancellation_survive_store_reload() -> io::Result<()> {
    let mut temp = Staging::new(&std::env::temp_dir(), "product-workflow-test-")?;
    let definition: ProductWorkflowDefinition = serde_json::from_value(
        json!({"id":"extract","name":"Extract","schema_version":1,"revision":1,"mode":"extract","profile_ids":["one"],"origins":["https://example.org"],"steps":[{"origin":"https://example.org","selector":"p::text"}]}),
    )?;
    ProductStore(temp.path()?).save(&definition)?;
    let reloaded = ProductStore(temp.path()?);
    assert_eq!(reloaded.load("extract")?.revision, 1);
    assert!(definition.profiles(&["two".into()]).is_err());
    let run = reloaded.begin(&definition, numera_core::native_entry::now()?)?;
    assert!(reloaded.cancel(&run.run_id)?.cancelled);
    assert!(ProductStore(temp.path()?).runs()?[0].cancelled);
    temp.cleanup()
}

#[test]
fn offline_metadata_leaves_active_generation_and_preferences_unchanged() -> io::Result<()> {
    let mut state = ScraplingManifest::default();
    set_generations(&mut state, "active", None);
    state.active_version = Some(VERSION.into());
    assert!(
        process_metadata(
            &mut state,
            Err(io::Error::from(io::ErrorKind::NotConnected))
        )?
        .is_none()
    );
    assert_eq!(state.progress, "unavailable");
    assert_eq!(active_generation(&state), Some("active"));
    assert_eq!(state.latest_upstream_version, None);
    assert!(!state.auto_update);
    Ok(())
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

#[test]
fn explicit_origin_and_parser_bounds_are_required() -> Result<(), Box<dyn std::error::Error>> {
    for origin in [
        "file:///",
        "https://user@example.com",
        "https://example.com/private",
    ] {
        assert!(parse_origin(origin).is_err());
    }
    let mut request: ExtractRequest = serde_json::from_str(
        r##"{"mode":"page_snapshot","origin":"http://127.0.0.1:80","profile_id":"test","selector":"#test"}"##,
    )?;
    assert_eq!(
        request.validate()?.origin().ascii_serialization(),
        "http://127.0.0.1"
    );
    assert_eq!(request.selectors, ["#test"]);
    request.max_bytes = MAX_HTML + 1;
    assert!(request.validate().is_err());
    Ok(())
}

#[test]
fn extraction_result_retention_is_explicit_and_survives_reload() -> io::Result<()> {
    let mut temporary = Staging::new(&std::env::temp_dir(), "workflow-retention-test-")?;
    let legacy = json!({"id":"extract","name":"Extract","schema_version":1,"revision":1,"mode":"extract","profile_ids":["one"],"origins":["https://example.org"],"steps":[{"origin":"https://example.org","selector":"p::text"}]});
    let definition: ProductWorkflowDefinition = serde_json::from_value(legacy.clone())?;
    assert_eq!(serde_json::to_value(&definition)?["retain_results"], false);
    let mut opted_in = legacy;
    opted_in["retain_results"] = true.into();
    let definition: ProductWorkflowDefinition = serde_json::from_value(opted_in)?;
    let store = ProductStore(temporary.path()?);
    store.save(&definition)?;
    let restored = store.load("extract")?;
    assert_eq!(serde_json::to_value(&restored)?["retain_results"], true);
    let run = store.begin(&restored, numera_core::native_entry::now()?)?;
    assert_eq!(serde_json::to_value(&run)?["retain_results"], true);
    assert_eq!(
        serde_json::to_value(store.runs()?)?[0]["retain_results"],
        true
    );
    temporary.cleanup()
}

#[test]
fn parser_runtime_provenance_requires_the_complete_locked_dependency_set()
-> Result<(), Box<dyn std::error::Error>> {
    let mut report: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/scrapling-install-report.json"))?;
    let wheel = std::env::temp_dir().join(WHEEL);
    let local = reqwest::Url::from_file_path(&wheel).map_err(|_| "Fixture wheel path invalid")?;
    let mut packages = serde_json::Map::new();
    let mut source = None;
    for item in report["install"]
        .as_array_mut()
        .ok_or("Install rows missing")?
    {
        let name = item["metadata"]["name"]
            .as_str()
            .ok_or("Package name missing")?
            .replace('_', "-");
        packages.insert(name.clone(), item["metadata"]["version"].clone());
        if name == "scrapling" {
            source = item["download_info"]["url"].as_str().map(str::to_owned);
            item["download_info"]["url"] = local.as_str().into();
        }
    }
    packages.insert("pip".into(), report["pip_version"].clone());
    let inspection = json!({"python":{
        "version":report["environment"]["python_full_version"],
        "implementation":report["environment"]["implementation_name"],
        "system":report["environment"]["platform_system"],
        "machine":report["environment"]["platform_machine"],
        "cache_tag":"cpython-312", "abi":"cpython-312-x86_64-linux-gnu",
        "interpreter_platform":"linux-x86_64", "supported_build":true, "executable_sha256":"a".repeat(64)
    }, "packages":packages, "fetchers_available":false});
    let source = source.ok_or("Scrapling source URL missing")?;
    let validated = provenance(
        &serde_json::to_vec(&report)?,
        &serde_json::to_vec(&inspection)?,
        &wheel,
        &source,
    )?;
    assert_eq!(
        validated["dependencies"]
            .as_array()
            .ok_or("Provenance dependencies missing")?
            .len(),
        8
    );
    assert_eq!(
        validated["python"]["version"],
        report["environment"]["python_full_version"]
    );
    assert_eq!(
        validated["requirements_sha256"].as_str().map(str::len),
        Some(64)
    );
    for damage in [
        "missing",
        "extra",
        "version",
        "hash",
        "origin",
        "reselected-scrapling",
        "installed-version",
        "missing-installed",
        "unexpected-installed",
        "python-version",
        "python-hash",
    ] {
        let mut changed = report.clone();
        let mut installed = inspection.clone();
        match damage {
            "missing" => {
                changed["install"]
                    .as_array_mut()
                    .ok_or("Install rows missing")?
                    .pop();
            }
            "extra" => {
                let item = changed["install"][0].clone();
                changed["install"]
                    .as_array_mut()
                    .ok_or("Install rows missing")?
                    .push(item);
            }
            "version" => changed["install"][1]["metadata"]["version"] = "0.0.0".into(),
            "hash" => {
                changed["install"][1]["download_info"]["archive_info"]["hashes"]["sha256"] =
                    "0".repeat(64).into()
            }
            "origin" => {
                changed["install"][1]["download_info"]["url"] =
                    "https://example.invalid/cssselect.whl".into()
            }
            "reselected-scrapling" => {
                let item = changed["install"]
                    .as_array_mut()
                    .ok_or("Install rows missing")?
                    .iter_mut()
                    .find(|item| item["metadata"]["name"] == "scrapling")
                    .ok_or("Scrapling report missing")?;
                item["download_info"]["url"] = source.clone().into();
            }
            "installed-version" => installed["packages"]["cssselect"] = "0.0.0".into(),
            "missing-installed" => {
                installed["packages"]
                    .as_object_mut()
                    .ok_or("Installed package map missing")?
                    .remove("cssselect");
            }
            "unexpected-installed" => installed["packages"]["unreviewed-package"] = "1.0".into(),
            "python-version" => installed["python"]["version"] = "3.10.0".into(),
            "python-hash" => installed["python"]["executable_sha256"] = "unknown".into(),
            _ => unreachable!(),
        }
        assert!(
            provenance(
                &serde_json::to_vec(&changed)?,
                &serde_json::to_vec(&installed)?,
                &wheel,
                &source
            )
            .is_err(),
            "Accepted {damage} runtime provenance"
        );
    }
    let requirements = install_requirements()?;
    assert!(requirements.contains(&format!("./{WHEEL} \\")));
    assert!(!requirements.contains("scrapling=="));
    assert!(requirements.contains(&format!("--hash=sha256:{SHA256}")));
    assert!(!requirements.contains("[fetchers]"));
    Ok(())
}

#[test]
fn legacy_parser_generations_report_unrecorded_provenance_without_losing_ownership()
-> io::Result<()> {
    let mut temporary = Staging::new(&std::env::temp_dir(), "scrapling-legacy-provenance-")?;
    let root = temporary.path()?;
    let mut manifest = ScraplingManifest::default();
    manifest.active_version = Some(VERSION.into());
    manifest.installed_version = Some(VERSION.into());
    let legacy = "runtime-0.5.1-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let venv = directory(root).join(legacy);
    fs::create_dir_all(&venv)?;
    manifest.runtimes.push(RuntimeEntry {
        version: "0.5.1".into(),
        generation: legacy.into(),
    });
    set_generations(&mut manifest, legacy, None);
    save(root, &manifest)?;
    let status = status(root)?;
    assert_eq!(status["runtimes"][0]["provenance"]["state"], "unrecorded");
    assert_eq!(status["health"], "broken");
    assert_eq!(active_generation(&read(root)?), Some(legacy));
    assert!(venv.is_dir());
    assert!(!venv.join("numera-runtime-provenance.json").exists());
    temporary.cleanup()
}

#[test]
fn extraction_pages_cdp_refusal_and_support_contract_are_typed()
-> Result<(), Box<dyn std::error::Error>> {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use serde_json::Value;
    use tower::ServiceExt;
    let mut area = Staging::new(&std::env::temp_dir(), "owned-page-contract-")?;
    let root = area.path()?;
    let now = numera_core::native_entry::now()?;
    let profile = numera_core::conversion::to_engine(
        &json!({"id":"firefox-profile","name":"Firefox","engine":"camoufox","os":"windows","seed":42}),
        now,
    )?;
    numera_core::storage::repo::ProfileRepo::new(root.into(), None).save(profile, now)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let app = numera_core::http::application::router(root.into(), "test-token", "", None, "fixture-host", Default::default()).await?;
        let request = |method, path, value: Value| Request::builder().method(method).uri(path)
            .header("authorization", "Bearer test-token").header("content-type", "application/json")
            .body(Body::from(value.to_string()));
        let pages = app.clone().oneshot(request("GET", "/api/profiles/firefox-profile/pages", Value::Null)?).await?;
        assert_eq!(pages.status(), 409);
        let arguments = json!({"mode":"cdp_attach","profile_id":"firefox-profile","origin":"https://example.test","selector":"p"});
        let refusal = app.clone().oneshot(request("POST", "/api/integrations/scrapling/extract", arguments.clone())?).await?;
        assert_eq!(refusal.status(), 422);
        let refusal: Value = serde_json::from_slice(&to_bytes(refusal.into_body(), 32768).await?)?;
        assert_eq!(refusal["failure_code"], "cdp_unsupported");
        let mcp = app.clone().oneshot(request("POST", "/api/mcp", json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"extract","arguments":arguments}}))?).await?;
        let mcp: Value = serde_json::from_slice(&to_bytes(mcp.into_body(), 32768).await?)?;
        assert_eq!(mcp["result"]["isError"], true);
        assert_eq!(mcp["result"]["structuredContent"]["failure_code"], "cdp_unsupported");
        let support = app.clone().oneshot(request("GET", "/api/support", Value::Null)?).await?;
        let support: Value = serde_json::from_slice(&to_bytes(support.into_body(), 32768).await?)?;
        let mcp = app.oneshot(request("POST", "/api/mcp", json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_support_info","arguments":{}}}))?).await?;
        let mcp: Value = serde_json::from_slice(&to_bytes(mcp.into_body(), 32768).await?)?;
        assert_eq!(support, mcp["result"]["structuredContent"]);
        assert_eq!(support["wallets"].as_array().ok_or("Wallets missing")?.len(), 8);
        Ok::<_, Box<dyn std::error::Error>>(())
    })?;
    area.cleanup()?;
    Ok(())
}

#[cfg(feature = "native-product")]
#[test]
fn legacy_candidate_results_agree_across_cli_http_mcp_and_restart()
-> Result<(), Box<dyn std::error::Error>> {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use numera_core::ownership::capture::{self, Limits};
    use serde_json::Value;
    use std::{process::Command, time::Duration};
    use tower::ServiceExt;

    let mut area = Staging::new(&std::env::temp_dir(), "candidate-result-surfaces-")?;
    let root = area.path()?;
    let now = numera_core::native_entry::now()?;
    let directory = root.join("product-workflow-runs");
    fs::create_dir_all(&directory)?;
    let candidate: Value =
        serde_json::from_str(include_str!("fixtures/product-workflow-pr135-inline.json"))?;
    for (id, age, consent) in [
        ("live", 60.0, true),
        ("expired", 86_460.0, true),
        ("unsupported", 60.0, false),
    ] {
        let mut document = candidate.clone();
        document["run_id"] = json!(id);
        document["started_at"] = json!(now - age);
        document["finished_at"] = json!(now - age + 0.5);
        document["retain_results"] = json!(consent);
        fs::write(
            directory.join(format!("{id}.json")),
            serde_json::to_vec(&document)?,
        )?;
    }
    let unsupported = fs::read(directory.join("unsupported.json"))?;
    let cli = |args: &[&str]| -> Result<(i32, Value), Box<dyn std::error::Error>> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_numera-engine"));
        command
            .arg("--data-dir")
            .arg(root)
            .args(args)
            .arg("--json")
            .env("NUMERA_LOG_DIR", root.join("logs"))
            .env_remove("NUMERA_PASSWORD")
            .env_remove("NUMERA_API_URL")
            .env_remove("NUMERA_NATIVE_SUPERVISE")
            .env_remove("NUMERA_NATIVE_JOB_GATE");
        let output = capture::run(
            &mut command,
            Limits {
                wall: Duration::from_secs(15),
                idle: Duration::from_secs(15),
                bytes: 64 * 1024,
                cleanup: Duration::from_secs(3),
            },
        )?;
        Ok((output.exit, serde_json::from_slice(&output.stdout)?))
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    for _ in 0..2 {
        runtime.block_on(async {
            let app = numera_core::http::application::router(root.into(), "test-token", "", None, "fixture-host", Default::default()).await?;
            let request = |method, path: &str, value: Value| Request::builder().method(method).uri(path)
                .header("authorization", "Bearer test-token").header("content-type", "application/json")
                .body(Body::from(value.to_string()));
            let response = app.clone().oneshot(request("GET", "/api/workflows/runs", Value::Null)?).await?;
            assert_eq!(response.status(), 200);
            let history: Value = serde_json::from_slice(&to_bytes(response.into_body(), 64 * 1024).await?)?;
            assert!(history["runs"].as_array().ok_or("Run history missing")?.iter().all(|run| run["artifacts"] == json!([])));
            let (exit, cli_history) = cli(&["workflow", "runs"])?;
            assert_eq!(exit, 0);
            assert_eq!(cli_history, history);
            for (id, status, code) in [("live", 200, None), ("expired", 410, Some("result_expired")), ("unsupported", 404, Some("result_unavailable"))] {
                for export in [false, true] {
                    let operation = if export { "export" } else { "results" };
                    let path = format!("/api/workflows/runs/{id}/{operation}");
                    let response = app.clone().oneshot(request(
                        if export { "POST" } else { "GET" }, &path,
                        if export { json!({"format":"csv"}) } else { Value::Null },
                    )?).await?;
                    assert_eq!(response.status().as_u16(), status, "{id}/{operation}");
                    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 64 * 1024).await?)?;
                    let arguments = if export { json!({"run_id":id,"format":"csv"}) } else { json!({"run_id":id}) };
                    let tool = if export { "workflow_export" } else { "workflow_results" };
                    let mcp = app.clone().oneshot(request("POST", "/api/mcp", json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":arguments}}))?).await?;
                    let mcp: Value = serde_json::from_slice(&to_bytes(mcp.into_body(), 64 * 1024).await?)?;
                    let mut args = vec!["workflow", operation, id];
                    if export { args.extend(["--format", "csv"]); }
                    let (exit, cli_body) = cli(&args)?;
                    assert_eq!(exit, i32::from(code.is_some()));
                    assert_eq!(mcp["result"]["isError"], code.is_some());
                    assert_eq!(mcp["result"]["_meta"]["exitCode"], exit);
                    if let Some(code) = code {
                        assert_eq!(body["code"], code);
                        assert_eq!(cli_body["code"], code);
                        assert_eq!(mcp["result"]["structuredContent"]["code"], code);
                    } else {
                        assert_eq!(cli_body, body);
                        assert_eq!(mcp["result"]["structuredContent"], body);
                        if export {
                            assert_eq!(body["count"], 1);
                            assert!(body["content"].as_str().ok_or("CSV content missing")?.contains("\"70646afdab3e\",1,"));
                        } else {
                            assert_eq!(body["expires_at"], now - 60.0 + 86_400.0);
                            assert_eq!(body["artifacts"][0]["step_index"], 1);
                            assert_eq!(body["artifacts"][0]["result"]["rows"], json!([["selected-one", "selected-two"]]));
                            assert!(body["artifacts"][0].get("page_ref").is_none());
                        }
                    }
                }
            }
            Ok::<_, Box<dyn std::error::Error>>(())
        })?;
    }
    assert_eq!(fs::read(directory.join("unsupported.json"))?, unsupported);
    assert!(!root.join("product-workflow-results/expired.json").exists());
    assert!(
        !root
            .join("product-workflow-results/unsupported.json")
            .exists()
    );
    area.cleanup()?;
    Ok(())
}
