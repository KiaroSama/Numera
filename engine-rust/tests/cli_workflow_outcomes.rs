#![cfg(feature = "native-product")]

use numera_core::ownership::capture::{self, Limits};
use serde_json::Value;
use std::{
    io,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};
mod common;

fn engine_command(root: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_numera-engine"));
    command
        .arg("--data-dir")
        .arg(root)
        .args(args)
        .arg("--json")
        .env("NUMERA_LOG_DIR", root.join("logs"))
        .env_remove("NUMERA_PASSWORD")
        .env_remove("NUMERA_NATIVE_SUPERVISE")
        .env_remove("NUMERA_NATIVE_JOB_GATE");
    command
}

fn run(root: &Path, args: &[&str]) -> Result<(i32, Value), Box<dyn std::error::Error>> {
    let result = capture::run(
        &mut engine_command(root, args),
        Limits {
            wall: Duration::from_secs(15),
            idle: Duration::from_secs(15),
            bytes: 64 * 1024,
            cleanup: Duration::from_secs(5),
        },
    )?;
    Ok((result.exit, serde_json::from_slice(&result.stdout)?))
}

#[test]
fn unknown_profile_fails_inline_and_in_detached_history() -> Result<(), Box<dyn std::error::Error>>
{
    let temporary = common::TempDirectory::new("workflow-outcomes")?;
    let root = temporary.path();
    let definition = r#"{"mode":"qa","id":"smoke","name":"Smoke","steps":[{"action":"navigate","target":"http://127.0.0.1:9/"}]}"#;
    let (exit, response) = run(root, &["workflow", "save", "--workflow", definition])?;
    assert_eq!(exit, 0, "{response}");
    let (exit, report) = run(root, &["workflow", "run", "smoke", "--profile", "missing"])?;
    assert_eq!(exit, 1);
    assert_eq!(report["outcome"], "failed");
    assert_eq!(report["results"][0]["profile_id"], "missing");
    assert_eq!(report["results"][0]["ok"], false);

    // The capture helper would terminate the supervisor when the launcher exits.
    let launcher = engine_command(
        root,
        &[
            "workflow",
            "run",
            "smoke",
            "--profile",
            "missing",
            "--detach",
        ],
    )
    .output()?;
    assert!(
        launcher.status.success(),
        "{}",
        String::from_utf8_lossy(&launcher.stderr)
    );
    let launched: Value = serde_json::from_slice(&launcher.stdout)?;
    let id = launched["id"]
        .as_str()
        .ok_or_else(|| io::Error::other("Missing detached job ID"))?;
    let store = numera_core::jobs::JobStore::new(root.to_path_buf());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs_f64();
        let record = store
            .get(id, now)?
            .ok_or_else(|| io::Error::other("Missing detached job"))?;
        if record["running"] == false {
            assert_eq!(record["state"], "failed", "{record}");
            assert_eq!(record["outcome"], "failed", "{record}");
            assert_eq!(record["exit"], 1);
            break;
        }
        if Instant::now() >= deadline {
            store.stop(id, "workflow-fixture", now)?;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Job never settled: {record}"),
            )
            .into());
        }
        thread::sleep(Duration::from_millis(25));
    }
    temporary.cleanup()?;
    Ok(())
}

#[test]
fn detached_extraction_without_result_retention_is_refused_before_spawn()
-> Result<(), Box<dyn std::error::Error>> {
    let temporary = common::TempDirectory::new("workflow-detached-retention")?;
    let root = temporary.path();
    let definition = r#"{"id":"extract","name":"Extract","schema_version":1,"revision":1,"mode":"extract","profile_ids":["missing"],"origins":["https://example.org"],"steps":[{"origin":"https://example.org","selector":"p::text"}]}"#;
    assert_eq!(
        run(root, &["workflow", "save", "--workflow", definition])?.0,
        0
    );
    let output = engine_command(root, &["workflow", "run", "extract", "--detach"]).output()?;
    assert!(!output.status.success());
    let message = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(message.contains("retain_results=true"), "{message}");
    let (_, jobs) = run(root, &["jobs", "list"])?;
    assert!(jobs["jobs"].as_array().is_none_or(Vec::is_empty), "{jobs}");
    temporary.cleanup()?;
    Ok(())
}

#[test]
fn disabled_scrapling_update_cannot_report_successful_activation()
-> Result<(), Box<dyn std::error::Error>> {
    let temporary = common::TempDirectory::new("scrapling-disabled-apply")?;
    let root = temporary.path();
    let output = engine_command(root, &["scrapling", "update", "apply"])
        .env("NUMERA_SCRAPLING_DISABLED", "1")
        .output()?;
    let response: Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(response["enabled"], false);
    assert_eq!(response["available"], false);
    assert_eq!(output.status.code(), Some(1), "{response}");
    let status = engine_command(root, &["scrapling", "status"])
        .env("NUMERA_SCRAPLING_DISABLED", "1")
        .output()?;
    assert!(
        status.status.success(),
        "Diagnostic status remains readable while disabled"
    );
    assert!(
        !root.join("scrapling").exists(),
        "Disabled installation wrote runtime state"
    );
    temporary.cleanup()?;
    Ok(())
}
