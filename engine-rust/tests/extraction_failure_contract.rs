#![cfg(all(feature = "test-support", feature = "native-product"))]

use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use numera_core::{
    integrations::scrapling_updates::{RuntimeEntry, ScraplingManifest, testing::*},
    ownership::capture::{self, Limits},
    storage::{archive_paths::Staging, atomic},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, io, path::Path, process::Command, time::Duration};
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;
const GENERATION: &str = "gen-11111111111111111111111111111111";
const INTERPRETER: &[u8] = b"non-executable interpreter fixture; must never reach the parser";
const TOKEN: &str = "synthetic-extraction-failure-token";

fn fixture_runtime(root: &Path) -> TestResult {
    let mut report: Value =
        serde_json::from_str(include_str!("fixtures/scrapling-install-report.json"))?;
    let wheel = root.join(WHEEL);
    let local = reqwest::Url::from_file_path(&wheel).map_err(|()| "Invalid fixture wheel")?;
    let mut source = String::new();
    let mut installed = json!({"pip":report["pip_version"]});
    for row in report["install"]
        .as_array_mut()
        .ok_or("Install rows missing")?
    {
        let name = row["metadata"]["name"]
            .as_str()
            .ok_or("Package name missing")?
            .replace('_', "-");
        installed[&name] = row["metadata"]["version"].clone();
        if name == "scrapling" {
            source = row["download_info"]["url"]
                .as_str()
                .ok_or("Wheel source missing")?
                .into();
            row["download_info"]["url"] = local.as_str().into();
        }
    }
    let inspection = json!({"python":{
        "version":"3.12.16","implementation":"cpython","cache_tag":"cpython-312",
        "system":"Linux","machine":"x86_64","abi":"cpython-312-x86_64-linux-gnu",
        "interpreter_platform":"linux-x86_64","supported_build":true,
        "executable_sha256":Sha256::digest(INTERPRETER).iter().map(|byte| format!("{byte:02x}")).collect::<String>()
    }, "packages":installed,"fetchers_available":false});
    let receipt = provenance(
        &serde_json::to_vec(&report)?,
        &serde_json::to_vec(&inspection)?,
        &wheel,
        &source,
    )?;
    let generation = directory(root).join(GENERATION);
    let python = interpreter(&generation);
    fs::create_dir_all(python.parent().ok_or("Interpreter directory missing")?)?;
    fs::write(&python, INTERPRETER)?;
    atomic::write_json(&generation.join("numera-runtime-provenance.json"), &receipt)?;
    let mut manifest = ScraplingManifest::default();
    manifest.active_version = Some(VERSION.into());
    manifest.installed_version = Some(VERSION.into());
    manifest.runtimes.push(RuntimeEntry {
        version: VERSION.into(),
        generation: GENERATION.into(),
    });
    set_generations(&mut manifest, GENERATION, None);
    save(root, &manifest)?;
    assert_eq!(status(root)?["health"], "healthy");
    Ok(())
}

fn arguments(origin: &str, url: &str) -> Value {
    json!({"job_id":"policy-probe","mode":"isolated_http","origin":origin,"url":url,"selector":"p::text"})
}

fn assert_refusal(result: &Value, code: &str) -> TestResult {
    assert_eq!(result["status"], "failed", "{result}");
    assert_eq!(result["failure_code"], code, "{result}");
    assert_eq!(result["rows"], json!([]));
    assert_eq!(result["links"], json!([]));
    let warnings = result["warnings"].as_array().ok_or("Warnings missing")?;
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].as_str().is_some_and(|text| text.len() <= 128));
    let serialized = serde_json::to_string(result)?;
    for sensitive in [
        "private-document",
        "synthetic-secret",
        "credential-user",
        "credential-password",
    ] {
        assert!(
            !serialized.contains(sensitive),
            "Extraction diagnostics disclosed request data"
        );
    }
    Ok(())
}

fn request(method: &str, path: &str, value: &Value) -> Result<Request<Body>, axum::http::Error> {
    Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("content-type", "application/json")
        .body(Body::from(value.to_string()))
}

fn cli(
    root: &Path,
    spelling: &[&str],
    origin: &str,
    url: &str,
    json_output: bool,
) -> Result<capture::Output, capture::Failure> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_numera-engine"));
    command
        .arg("--data-dir")
        .arg(root)
        .args(spelling)
        .args([
            "--job-id",
            "policy-probe",
            "--mode",
            "isolated_http",
            "--origin",
            origin,
            "--url",
            url,
            "--selector",
            "p::text",
        ])
        .env("NUMERA_LOG_DIR", root.join("logs"))
        .env_remove("NUMERA_PASSWORD")
        .env_remove("NUMERA_SCRAPLING_DISABLED")
        .env_remove("NUMERA_NATIVE_JOB_GATE");
    if json_output {
        command.arg("--json");
    }
    capture::run(
        &mut command,
        Limits {
            wall: Duration::from_secs(15),
            idle: Duration::from_secs(15),
            bytes: 32 * 1024,
            cleanup: Duration::from_secs(3),
        },
    )
}

#[test]
fn isolated_http_policy_refusal_survives_cli_and_stdio_mcp() -> TestResult {
    let mut scratch = Staging::new(&std::env::temp_dir(), "extraction-failure-cli-")?;
    let root = scratch.path()?;
    fixture_runtime(root)?;
    let before = fs::read(directory(root).join("manifest.json"))?;
    for (origin, url, expected) in [
        (
            "http://127.0.0.1",
            "http://127.0.0.1/private-document?token=synthetic-secret",
            "http_policy_denied",
        ),
        (
            "https://example.org",
            "https://example.net/private-document?token=synthetic-secret",
            "origin_denied",
        ),
    ] {
        let mut expected_payload = None;
        for spelling in [&["extract"][..], &["scrapling", "extract"][..]] {
            for json_output in [true, false] {
                let output = cli(root, spelling, origin, url, json_output)?;
                assert_eq!(output.exit, 1);
                let actual: Value = serde_json::from_slice(&output.stdout)?;
                assert_refusal(&actual, expected)?;
                if let Some(payload) = &expected_payload {
                    assert_eq!(
                        &actual, payload,
                        "CLI aliases or output modes changed the failure contract"
                    );
                } else {
                    expected_payload = Some(actual);
                }
            }
        }
        let args = arguments(origin, url);
        for name in ["extract", "scrapling_extract"] {
            let mcp = numera_core::mcp_command::call(
                Path::new(env!("CARGO_BIN_EXE_numera-engine")),
                Some(root),
                None,
                name,
                args.as_object().ok_or("Arguments missing")?,
            )?;
            assert_eq!(mcp["isError"], true);
            assert_eq!(mcp["_meta"]["exitCode"], 1);
            assert_refusal(&mcp["structuredContent"], expected)?;
            assert_eq!(Some(&mcp["structuredContent"]), expected_payload.as_ref());
        }
    }
    assert_eq!(
        fs::read(directory(root).join("manifest.json"))?,
        before,
        "An HTTP refusal must not roll back or block the parser runtime"
    );
    scratch.cleanup()?;
    Ok(())
}

#[test]
fn isolated_http_policy_and_origin_failures_survive_http_and_mcp() -> TestResult {
    let mut scratch = Staging::new(&std::env::temp_dir(), "extraction-failure-http-")?;
    let root = scratch.path()?;
    fixture_runtime(root)?;
    let before = fs::read(directory(root).join("manifest.json"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let app = numera_core::http::application::router(root.into(), TOKEN, "", None, "fixture-host", Default::default()).await?;
        for (origin, url, expected) in [
            ("http://127.0.0.1", "http://127.0.0.1/private-document?token=synthetic-secret", "http_policy_denied"),
            ("http://[::1]", "http://[::1]/private-document?token=synthetic-secret", "http_policy_denied"),
            ("https://example.org", "https://example.net/private-document?token=synthetic-secret", "origin_denied"),
            ("https://example.org", "https://credential-user:credential-password@example.org/private-document", "origin_denied"),
            ("https://example.org", "https://example.org/private-document#synthetic-secret", "origin_denied"),
        ] {
            let args = arguments(origin, url);
            let response = app.clone().oneshot(request("POST", "/api/integrations/scrapling/extract", &args)?).await?;
            assert_eq!(response.status(), 200);
            assert_eq!(response.headers()["cache-control"], "no-store");
            let actual: Value = serde_json::from_slice(&to_bytes(response.into_body(), 32768).await?)?;
            assert_refusal(&actual, expected)?;
            let message = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"extract","arguments":args}});
            let response = app.clone().oneshot(request("POST", "/api/mcp", &message)?).await?;
            assert_eq!(response.status(), 200);
            let mcp: Value = serde_json::from_slice(&to_bytes(response.into_body(), 32768).await?)?;
            assert_eq!(mcp["result"]["isError"], true);
            assert_eq!(mcp["result"]["_meta"]["exitCode"], 1);
            assert_refusal(&mcp["result"]["structuredContent"], expected)?;
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    })?;
    assert_eq!(fs::read(directory(root).join("manifest.json"))?, before);
    scratch.cleanup()?;
    Ok(())
}

#[test]
fn isolated_http_keeps_missing_and_corrupt_runtime_failures() -> TestResult {
    let mut scratch = Staging::new(&std::env::temp_dir(), "extraction-failure-runtime-")?;
    let root = scratch.path()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    for corrupt in [false, true] {
        if corrupt {
            fixture_runtime(root)?;
            fs::write(
                interpreter(&directory(root).join(GENERATION)),
                b"corrupt interpreter",
            )?;
        }
        runtime.block_on(async {
            let app = numera_core::http::application::router(
                root.into(),
                TOKEN,
                "",
                None,
                "fixture-host",
                Default::default(),
            )
            .await?;
            let args = arguments(
                "http://127.0.0.1",
                "http://127.0.0.1/private-document?token=synthetic-secret",
            );
            let response = app
                .oneshot(request(
                    "POST",
                    "/api/integrations/scrapling/extract",
                    &args,
                )?)
                .await?;
            assert_eq!(response.status(), 200);
            let result: Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 32768).await?)?;
            assert_refusal(&result, "runtime_invalid")
        })?;
    }
    scratch.cleanup()?;
    Ok(())
}

#[test]
fn documented_extraction_codes_cover_http_failures() -> TestResult {
    let mut scratch = Staging::new(&std::env::temp_dir(), "extraction-failure-schema-")?;
    let root = scratch.path()?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let app = numera_core::http::application::router(
                root.into(),
                TOKEN,
                "",
                None,
                "fixture-host",
                Default::default(),
            )
            .await?;
            let response = app
                .oneshot(request("GET", "/openapi.json", &Value::Null)?)
                .await?;
            assert_eq!(response.status(), 200);
            let document: Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await?)?;
            let codes = document["components"]["schemas"]["NativeExtractionFailure"]["enum"]
                .as_array()
                .ok_or_else(|| io::Error::other("Extraction failure enum missing"))?;
            for code in [
                "http_policy_denied",
                "http_fetch_failed",
                "origin_denied",
                "runtime_invalid",
                "timeout",
            ] {
                assert!(
                    codes.contains(&json!(code)),
                    "Documented extraction code missing: {code}"
                );
            }
            Ok::<_, Box<dyn std::error::Error>>(())
        })?;
    scratch.cleanup()?;
    Ok(())
}

#[test]
fn support_alias_preserves_http_payload_in_native_cli_and_stdio_mcp() -> TestResult {
    let mut scratch = Staging::new(&std::env::temp_dir(), "support-alias-contract-")?;
    let root = scratch.path()?;
    let expected: Value = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let app = numera_core::http::application::router(
                root.into(),
                TOKEN,
                "",
                None,
                "fixture-host",
                Default::default(),
            )
            .await?;
            let response = app
                .oneshot(request("GET", "/api/support", &Value::Null)?)
                .await?;
            assert_eq!(response.status(), 200);
            Ok::<_, Box<dyn std::error::Error>>(serde_json::from_slice(
                &to_bytes(response.into_body(), 32768).await?,
            )?)
        })?;
    for json_output in [true, false] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_numera-engine"));
        command
            .arg("--data-dir")
            .arg(root)
            .arg("support")
            .env("NUMERA_LOG_DIR", root.join("logs"))
            .env_remove("NUMERA_PASSWORD")
            .env_remove("NUMERA_NATIVE_JOB_GATE");
        if json_output {
            command.arg("--json");
        }
        let output = capture::run(
            &mut command,
            Limits {
                wall: Duration::from_secs(15),
                idle: Duration::from_secs(15),
                bytes: 32 * 1024,
                cleanup: Duration::from_secs(3),
            },
        )?;
        assert_eq!(
            output.exit, 0,
            "The native support alias did not reach its handler"
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout)?,
            expected,
            "Support output must contain exactly one copy of the HTTP payload"
        );
    }
    let mcp = numera_core::mcp_command::call(
        Path::new(env!("CARGO_BIN_EXE_numera-engine")),
        Some(root),
        None,
        "get_support_info",
        &serde_json::Map::new(),
    )?;
    assert_eq!(mcp["isError"], false);
    assert_eq!(mcp["_meta"]["exitCode"], 0);
    assert_eq!(mcp["structuredContent"], expected);
    scratch.cleanup()?;
    Ok(())
}
