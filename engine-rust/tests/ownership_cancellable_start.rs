#![cfg(all(
    feature = "test-support",
    feature = "native-product",
    feature = "native-browser"
))]

use numera_core::{
    self as core,
    browser::adapter::Adapter,
    ownership::{
        ready::StartupFailed,
        registry::{Registry, StopResult},
        session::Session,
    },
};
use serde_json::json;
use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
mod common;
#[path = "common/ownership_fixture.rs"]
mod ownership_fixture;

#[path = "common/ownership_process.rs"]
mod ownership_process;

type TestResult = Result<(), Box<dyn std::error::Error>>;
fn temp(name: &str) -> io::Result<common::TempDirectory> {
    common::TempDirectory::new(name)
}
fn wait_file(path: &Path) -> io::Result<()> {
    let end = Instant::now() + Duration::from_secs(10);
    while !path.is_file() {
        if Instant::now() >= end {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Rust fixture did not reach rendezvous",
            ));
        }
        thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}
fn fixture() -> io::Result<PathBuf> {
    ownership_fixture::binary()
}
fn command(mode: &str) -> io::Result<Command> {
    let mut command = Command::new(fixture()?);
    command.arg(mode);
    Ok(command)
}
fn profile(
    root: &Path,
    id: &str,
) -> Result<numera_core::models::Profile, Box<dyn std::error::Error>> {
    let profile = numera_core::conversion::to_engine(&json!({"id":id,"name":id}), 1000.0)
        .map_err(io::Error::other)?;
    Ok(numera_core::storage::repo::ProfileRepo::new(root.into(), None).save(profile, 1000.0)?)
}
fn activate_adapter(
    session: Session,
    root: &Path,
    backend: &str,
) -> Result<numera_core::browser::adapter::Adapter, StartupFailed> {
    let failure = |error: io::Error| StartupFailed {
        kind: "failed".into(),
        message: error.to_string(),
    };
    let mut child = command("adapter").map_err(failure)?;
    child.arg(root);
    let mut adapter = numera_core::browser::adapter::Adapter::spawn_admitted(
        session,
        &mut child,
        Duration::from_secs(2),
    )
    .map_err(failure)?;
    adapter
        .open(
            backend,
            Default::default(),
            Vec::new(),
            Duration::from_secs(2),
        )
        .map_err(failure)?;
    Ok(adapter)
}

const WAIT: Duration = Duration::from_secs(5);

fn failed(error: std::io::Error) -> StartupFailed {
    StartupFailed {
        kind: "failed".into(),
        message: error.to_string(),
    }
}

#[test]
fn cancelling_start_before_spawn_or_after_readiness_never_publishes_running() -> TestResult {
    for at_readiness in [false, true] {
        let root = temp("cancellable-start")?;
        profile(root.path(), "cancel")?;
        let root_path = root.path();
        let registry = Registry::new(root_path.to_owned(), "fixture-host".into(), None)?;
        thread::scope(|scope| -> TestResult {
            let (arrived, ready) = mpsc::channel();
            let (resume, paused) = mpsc::channel();
            let current = &registry;
            let start = scope.spawn(move || {
                current.open_browser("cancel", "cancel", |mut session, _| {
                    if at_readiness {
                        let adapter = activate_adapter(session, root_path, "playwright")?;
                        arrived.send(()).expect("startup arrived");
                        paused.recv_timeout(WAIT).expect("startup released");
                        return Ok(adapter);
                    }
                    arrived.send(()).expect("startup arrived");
                    paused.recv_timeout(WAIT).expect("startup released");
                    let mut fixture = command("adapter").map_err(failed)?;
                    let Err(error) = session.spawn(&mut fixture, "launch") else {
                        panic!("cancelled spawn succeeded");
                    };
                    assert_eq!(error.kind(), std::io::ErrorKind::Interrupted);
                    Err(failed(error))
                })
            });
            ready.recv_timeout(WAIT)?;
            let outcome = registry.stop_with_status("cancel", Duration::from_millis(100));
            resume.send(())?;
            assert_eq!(outcome?, StopResult::CancellationPending);
            assert!(start.join().expect("startup joined").is_err());
            assert!(!registry.running("cancel")?);
            assert!(!registry.owns("cancel")?);
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn stop_interrupts_hello_and_open_without_waiting_for_sdk_reply() -> TestResult {
    for operation in ["hello", "open"] {
        let root = temp("startup-rpc-cancel")?;
        let root_path = root.path();
        profile(root_path, "cancel")?;
        let registry = Registry::new(root_path.to_owned(), "fixture-host".into(), None)?;
        thread::scope(|scope| -> TestResult {
            let current = &registry;
            let (settled, result) = mpsc::channel();
            let start = scope.spawn(move || {
                let answer = current.open_browser("cancel", "cancel", |session, _| {
                    let mut child = ownership_process::command("rpc").map_err(failed)?;
                    child.arg(operation).arg(root_path);
                    let mut adapter =
                        Adapter::spawn_admitted(session, &mut child, Duration::from_secs(20))
                            .map_err(failed)?;
                    adapter
                        .open(
                            "playwright",
                            Default::default(),
                            Vec::new(),
                            Duration::from_secs(20),
                        )
                        .map_err(failed)?;
                    Ok(adapter)
                });
                settled.send(answer).expect("start result receiver");
            });
            wait_file(&root_path.join("adapter-paused"))?;
            assert_eq!(
                registry.stop_with_status("cancel", Duration::from_millis(100))?,
                StopResult::CancellationPending
            );
            let answer = result.recv_timeout(WAIT);
            if answer.is_err() {
                std::fs::write(root_path.join("adapter-resume"), b"resume")?;
            }
            start.join().expect("startup joined");
            let answer = answer.map_err(|error| {
                std::io::Error::other(format!("{operation} cancellation did not settle: {error}"))
            })?;
            assert_eq!(answer.expect_err("startup cancelled").kind, "cancelled");
            assert!(!registry.running("cancel")?);
            assert!(!registry.owns("cancel")?);
            assert!(matches!(
                core::ownership::claims::read(root_path, "cancel"),
                core::ownership::claims::Claim::Absent
            ));
            Ok(())
        })?;
    }
    Ok(())
}

#[test]
fn a_page_callback_does_not_hold_the_registry_for_other_profiles() -> TestResult {
    let root = temp("cancellable-start")?;
    let registry = Registry::new(root.path().to_owned(), "fixture-host".into(), None)?;
    for id in ["a", "b"] {
        profile(root.path(), id)?;
        registry.open_browser(id, id, |session, _| {
            let mut child = ownership_process::command("rpc").map_err(failed)?;
            Adapter::spawn_admitted(session, &mut child, WAIT).map_err(failed)
        })?;
    }
    thread::scope(|scope| -> TestResult {
        let (arrived, ready) = mpsc::channel();
        let (resume, paused) = mpsc::channel();
        let (finished, result) = mpsc::channel();
        let current = &registry;
        let page = scope.spawn(move || {
            current
                .with_owned_page("a", |_: &mut Adapter| {
                    arrived.send(()).expect("page callback arrived");
                    paused.recv_timeout(WAIT).expect("page callback released");
                    Ok(())
                })
                .expect("owned page")
                .is_ok()
        });
        ready.recv_timeout(WAIT)?;
        scope.spawn(move || {
            finished
                .send((|| {
                    std::io::Result::Ok((current.running("b")?, current.stop("b", WAIT)?))
                })())
                .expect("result received");
        });
        let observed = result.recv_timeout(Duration::from_secs(2));
        resume.send(())?;
        assert_eq!(observed??, (true, true));
        assert!(page.join().expect("page joined"));
        assert!(registry.stop("a", WAIT)?);
        Ok(())
    })
}
