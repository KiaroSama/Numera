#![cfg(feature = "native-product")]

use numera_core::{
    job_supervisor::SpawnOptions,
    jobs::JobStore,
    ownership::{
        capture::{self, Limits},
        identity,
    },
    storage::{atomic::write_json, repo::ProfileRepo},
    vault,
};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};
mod common;

const OLD: &str = "synthetic-detached-old-master";
const NEW: &str = "synthetic-detached-new-master";

fn now() -> std::io::Result<f64> {
    numera_core::native_entry::now()
}

fn finish(store: &JobStore, id: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let current = store.get(id, now()?)?.ok_or("Detached job disappeared")?;
        if current["running"] == false {
            return Ok(current);
        }
        if Instant::now() >= deadline {
            store.stop(id, "fixture-host", now()?)?;
            return Err("Detached job did not finish within its deadline".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn detached_vault_rotation_keeps_master_keys_out_of_job_artifacts()
-> Result<(), Box<dyn std::error::Error>> {
    let temporary = common::TempDirectory::new("job-vault-credentials")?;
    ProfileRepo::open(temporary.path().into(), None, None)?;
    vault::transaction::enable(temporary.path(), OLD)?;
    let store = JobStore::new(temporary.path().into());
    let argv = [
        "vault",
        "change",
        "--new-password",
        NEW,
        "--detach",
        "--json",
    ]
    .map(String::from);
    let handle = store.spawn_detached(SpawnOptions {
        executable: Path::new(env!("CARGO_BIN_EXE_numera-engine")),
        argv: &argv,
        command: "vault",
        profile: None,
        password: Some(OLD),
    })?;
    let id = handle["id"].as_str().ok_or("Detached job ID missing")?;
    let outcome = finish(&store, id)?;
    assert_eq!(
        outcome["exit"], 0,
        "Detached vault rotation did not execute"
    );
    let repository = ProfileRepo::new(temporary.path().into(), Some(NEW.into()));
    assert!(
        repository.unlocked()?,
        "Detached rotation did not retain the new master key"
    );
    for entry in fs::read_dir(temporary.path().join("jobs"))? {
        let path = entry?.path();
        if !path.is_file() {
            continue;
        }
        let bytes = fs::read(path)?;
        for secret in [OLD, NEW] {
            assert!(
                !bytes
                    .windows(secret.len())
                    .any(|window| window == secret.as_bytes()),
                "A detached job artifact retained a master password"
            );
        }
    }
    temporary.cleanup()?;
    Ok(())
}

fn rejected_handoff(key: Option<&str>) -> Result<(), Box<dyn std::error::Error>> {
    let temporary = common::TempDirectory::new("job-untrusted-handoff")?;
    ProfileRepo::open(temporary.path().into(), None, None)?;
    fs::create_dir_all(temporary.path().join("jobs"))?;
    let record = temporary.path().join("jobs/rejected.json");
    let executable = Path::new(env!("CARGO_BIN_EXE_numera-engine")).canonicalize()?;
    write_json(
        &record,
        &json!({"id":"rejected", "started":now()?, "pid":null}),
    )?;
    write_json(
        &record.with_extension("launch"),
        &json!({
            "id":"rejected", "root":temporary.path(), "executable":executable,
            "command":"list", "profile":null, "started":now()?,
            "argv":["--data-dir",temporary.path(),"list","--json"],
            "privateArgv":{"version":1,"ciphertext":"tampered-private-arguments"}
        }),
    )?;
    let mut command = Command::new(&executable);
    command
        .env("NUMERA_NATIVE_SUPERVISE", &record)
        .env("NUMERA_JOB_PARENT_PID", std::process::id().to_string())
        .env(
            "NUMERA_JOB_PARENT_TOKEN",
            identity::started_at(std::process::id())?
                .ok_or("Parent birth token missing")?
                .to_string(),
        )
        .env_remove("NUMERA_NATIVE_JOB_GATE")
        .env_remove("NUMERA_PASSWORD")
        .env_remove("NUMERA_JOB_ARGUMENT_KEY");
    if let Some(key) = key {
        command.env("NUMERA_JOB_ARGUMENT_KEY", key);
    }
    let output = capture::run(
        &mut command,
        Limits {
            wall: Duration::from_secs(30),
            idle: Duration::from_secs(30),
            bytes: 1024 * 1024,
            cleanup: Duration::from_secs(5),
        },
    )?;
    assert_ne!(output.exit, 0, "Untrusted detached request was accepted");
    assert!(
        !record.with_extension("log").exists(),
        "Untrusted detached request started a command"
    );
    assert!(
        !record.with_extension("ready").exists(),
        "Untrusted detached request published readiness"
    );
    let retained: Value = serde_json::from_slice(&fs::read(&record)?)?;
    assert!(
        retained["pid"].is_null(),
        "Untrusted detached request published a child identity"
    );
    temporary.cleanup()?;
    Ok(())
}

#[test]
fn detached_request_without_ephemeral_key_refuses_before_child_spawn()
-> Result<(), Box<dyn std::error::Error>> {
    rejected_handoff(None)
}

#[test]
fn detached_request_with_tampered_arguments_refuses_before_child_spawn()
-> Result<(), Box<dyn std::error::Error>> {
    rejected_handoff(Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="))
}

#[test]
fn detached_proxy_credentials_reach_execution_but_not_diagnostics()
-> Result<(), Box<dyn std::error::Error>> {
    use numera_core::storage::pool::ProxyPool;
    const USER: &str = "synthetic-detached-proxy-username";
    const PASS: &str = "synthetic-detached-proxy-password";
    const FAILED: &str = "synthetic-detached-failed-value";
    let executable = Path::new(env!("CARGO_BIN_EXE_numera-engine"));
    for password in [None, Some(OLD)] {
        let temporary = common::TempDirectory::new("job-proxy-credentials")?;
        let root = temporary.path();
        ProfileRepo::open(root.into(), None, None)?;
        if let Some(password) = password {
            vault::transaction::enable(root, password)?;
        }
        let pool = ProxyPool::new(root.into(), password.map(str::to_owned));
        let rows = pool.add_many(vec![
            json!({"type":"HTTPS","host":"proxy.example.test","port":443}),
        ])?;
        let proxy_id = rows[0]["id"].as_str().ok_or("Proxy ID missing")?;
        let store = JobStore::new(root.into());
        for (profile, secret, expected_exit) in [(proxy_id, PASS, 0), ("missing", FAILED, 1)] {
            let argv = [
                "pool", "edit", profile, "--user", USER, "--pass", secret, "--json",
            ]
            .map(String::from);
            let handle = store.spawn_detached(SpawnOptions {
                executable,
                argv: &argv,
                command: "pool",
                profile: None,
                password,
            })?;
            let id = handle["id"].as_str().ok_or("Detached job ID missing")?;
            let result = finish(&store, id)?;
            assert_eq!(result["exit"], expected_exit);
            assert!(
                !store.tail(&result, 30)?.is_empty(),
                "child emitted no captured diagnostics"
            );
            for args in [
                vec!["jobs", "show", id, "--json"],
                vec!["jobs", "list", "--json"],
            ] {
                let view = capture::run(
                    Command::new(executable)
                        .arg("--data-dir")
                        .arg(root)
                        .args(args),
                    Limits {
                        wall: Duration::from_secs(10),
                        idle: Duration::from_secs(10),
                        bytes: 256 * 1024,
                        cleanup: Duration::from_secs(3),
                    },
                )?;
                assert_eq!(view.exit, 0);
                let json: Value = serde_json::from_slice(&view.stdout)?;
                assert!(json.is_object());
                assert_no_job_secrets(&view.stdout, &[USER, PASS, OLD, FAILED]);
                assert_no_job_secrets(&view.stderr, &[USER, PASS, OLD, FAILED]);
            }
        }
        let stored = pool.get(proxy_id)?.ok_or("Edited proxy missing")?;
        assert!(
            stored["user"] == USER && stored["pass"] == PASS,
            "execution did not receive the original credentials"
        );
        for entry in fs::read_dir(root.join("jobs"))? {
            let path = entry?.path();
            if path.is_file() {
                assert_no_job_secrets(&fs::read(path)?, &[USER, PASS, OLD, FAILED]);
            }
        }
        temporary.cleanup()?;
    }
    Ok(())
}

fn assert_no_job_secrets(bytes: &[u8], secrets: &[&str]) {
    for secret in secrets {
        assert!(
            !bytes
                .windows(secret.len())
                .any(|window| window == secret.as_bytes()),
            "A detached diagnostic retained a secret"
        );
    }
}
