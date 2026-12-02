//! Supplemental controls for acceptance evidence; these do not claim live browser execution.
use numera_xtask::{
    acceptance::{request_within, scrapling::runtime_identity},
    ci::{self, workflow},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::Path,
    thread,
    time::Duration,
};

fn document(name: &str) -> ci::Result<Value> {
    workflow::parse(&fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.github/workflows")
            .join(format!("{name}.yml")),
    )?)
}

#[test]
fn live_parser_acceptance_cannot_be_skipped_or_replaced_by_an_isolated_parser() -> ci::Result<()> {
    let native = document("native-ci")?;
    let parser = document("scrapling-parser")?;
    workflow::parser_verification(&native, &parser)?;
    for damage in [
        "missing",
        "skipped",
        "softened",
        "standalone",
        "unbound-python",
        "missing-bootstrap",
        "no-evidence",
        "unrequired-tests",
        "compile-only-tests",
        "wrong-shell",
    ] {
        let mut changed = native.clone();
        if damage == "compile-only-tests" {
            let steps = changed["jobs"]["static"]["steps"]
                .as_array_mut()
                .ok_or("Static steps missing")?;
            let step = steps
                .iter_mut()
                .find(|step| {
                    step["run"]
                        .as_str()
                        .is_some_and(|run| run.contains("scrapling_live_acceptance_regressions"))
                })
                .ok_or("Supplemental invocation missing")?;
            step["run"] = step["run"]
                .as_str()
                .ok_or("Invocation invalid")?
                .replace("-- --test-threads=2", "--no-run -- --test-threads=2")
                .into();
        } else if damage == "unrequired-tests" {
            changed["jobs"]["static"]["steps"]
                .as_array_mut()
                .ok_or("Static steps missing")?
                .retain(|step| {
                    !step["run"]
                        .as_str()
                        .is_some_and(|run| run.contains("scrapling_live_acceptance_regressions"))
                });
        } else {
            let steps = changed["jobs"]["live"]["steps"]
                .as_array_mut()
                .ok_or("Live steps missing")?;
            let index = steps
                .iter()
                .position(|step| {
                    step["run"]
                        .as_str()
                        .is_some_and(|run| run.contains("ci acceptance scrapling"))
                })
                .ok_or("Live parser missing")?;
            match damage {
                "wrong-shell" => steps[index]["shell"] = json!("pwsh"),
                "missing" => {
                    steps.remove(index);
                }
                "skipped" => steps[index]["if"] = json!("false"),
                "softened" => steps[index]["continue-on-error"] = json!(true),
                "standalone" => {
                    steps[index]["run"] = json!("python tools/scrapling-parser/verify_runtime.py")
                }
                "unbound-python" => steps[index]["env"] = json!({}),
                "missing-bootstrap" => steps.retain(|step| step["id"] != "parser-python"),
                "no-evidence" => {
                    for step in steps {
                        if let Some(paths) = step["with"]["path"].as_str() {
                            step["with"]["path"] = paths
                                .lines()
                                .filter(|line| !line.contains("parser-live"))
                                .collect::<Vec<_>>()
                                .join("\n")
                                .into();
                        }
                    }
                }
                _ => unreachable!(),
            }
        }
        assert!(
            workflow::parser_verification(&changed, &parser).is_err(),
            "Accepted {damage}"
        );
    }
    Ok(())
}

#[test]
fn reopened_runtime_receipt_must_match_the_actual_worker_and_dependency_lock() -> ci::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let status = json!({"available":true,"health":"healthy","generation":format!("gen-{}", "a".repeat(32)),
    "version":"0.5.2","provenance":{"state":"recorded","manifest":{
        "worker_sha256":ci::digest(&root.join("engine-rust/src/integrations/scrapling_worker.py"))?,
        "requirements_sha256":ci::digest(&root.join("engine-rust/requirements/scrapling-parser/requirements.txt"))?,
        "dependencies":[{"name":"fixture"}],"scrapling_version":"0.5.2"
    }}});
    runtime_identity(&status)?;
    for damage in [
        "broken",
        "unavailable",
        "unrecorded",
        "generation",
        "worker",
        "lock",
        "dependencies",
        "version",
    ] {
        let mut changed = status.clone();
        match damage {
            "broken" => changed["health"] = json!("broken"),
            "unavailable" => changed["available"] = json!(false),
            "unrecorded" => changed["provenance"]["state"] = json!("unrecorded"),
            "generation" => changed["generation"] = json!("runtime-manually-repaired"),
            "worker" => changed["provenance"]["manifest"]["worker_sha256"] = json!("0".repeat(64)),
            "lock" => {
                changed["provenance"]["manifest"]["requirements_sha256"] = json!("0".repeat(64))
            }
            "dependencies" => changed["provenance"]["manifest"]["dependencies"] = json!([]),
            "version" => {
                changed["provenance"]["manifest"]["scrapling_version"] = json!("unreviewed")
            }
            _ => unreachable!(),
        }
        assert!(runtime_identity(&changed).is_err(), "Accepted {damage}");
    }
    Ok(())
}

#[test]
fn extended_http_budget_is_explicit_finite_and_enforced() -> ci::Result<()> {
    for budget in [Duration::ZERO, Duration::from_secs(61)] {
        assert!(request_within(1, "GET", "/api/ready", None, None, budget).is_err());
    }
    for (budget, success) in [
        (Duration::from_millis(20), false),
        (Duration::from_secs(1), true),
    ] {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let server = thread::spawn(move || -> std::io::Result<()> {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            let mut connection = loop {
                match listener.accept() {
                    Ok((connection, _)) => break connection,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && std::time::Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(5))
                    }
                    Err(error) => return Err(error),
                }
            };
            connection.set_nonblocking(false)?;
            connection.set_read_timeout(Some(Duration::from_secs(1)))?;
            connection.set_write_timeout(Some(Duration::from_secs(1)))?;
            let mut bytes = [0u8; 8192];
            if connection.read(&mut bytes)? == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "HTTP deadline fixture received no request bytes",
                ));
            }
            thread::sleep(Duration::from_millis(75));
            let _ = connection.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}");
            Ok(())
        });
        let response = request_within(port, "GET", "/api/ready", None, None, budget);
        server
            .join()
            .map_err(|_| "HTTP deadline fixture panicked")??;
        assert_eq!(response.is_ok(), success);
    }
    Ok(())
}
