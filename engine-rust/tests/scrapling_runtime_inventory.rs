#![cfg(feature = "test-support")]

use numera_core::{
    integrations::scrapling_updates::{RuntimeEntry, ScraplingManifest, testing::*},
    storage::{archive_paths::Staging, atomic},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    fs, io,
    path::{Path, PathBuf},
};

type TestResult = Result<(), Box<dyn std::error::Error>>;
const NEW: &str = "gen-11111111111111111111111111111111";
const PRIOR: &str = "gen-22222222222222222222222222222222";
const BROKEN: &str = "gen-33333333333333333333333333333333";
const LEGACY: &str = "runtime-0.5.1-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const FIXTURE_INTERPRETER: &[u8] = b"fixture interpreter identity";

fn entry(generation: &str) -> RuntimeEntry {
    RuntimeEntry {
        version: VERSION.into(),
        generation: generation.into(),
    }
}

fn inventory_inputs(
    root: &Path,
) -> Result<(Value, Value, PathBuf, String), Box<dyn std::error::Error>> {
    let mut report: Value =
        serde_json::from_str(include_str!("fixtures/scrapling-install-report.json"))?;
    let wheel = root.join(WHEEL);
    let local = reqwest::Url::from_file_path(&wheel).map_err(|()| "Invalid test wheel path")?;
    let mut source = String::new();
    let mut installed = json!({"pip":report["pip_version"]});
    let separators = regex::Regex::new(r"[-_.]+")?;
    for row in report["install"]
        .as_array_mut()
        .ok_or("Missing install report rows")?
    {
        let name = row["metadata"]["name"].as_str().ok_or("Missing name")?;
        let name = separators.replace_all(name, "-").to_ascii_lowercase();
        installed[name.as_str()] = row["metadata"]["version"].clone();
        if name == "scrapling" {
            source = row["download_info"]["url"]
                .as_str()
                .ok_or("Missing wheel URL")?
                .into();
            row["download_info"]["url"] = local.as_str().into();
        }
    }
    let inspection = json!({"python":{
        "version":"3.12.16","implementation":"cpython","cache_tag":"cpython-312",
        "system":"Linux","machine":"x86_64","abi":"cpython-312-x86_64-linux-gnu",
        "interpreter_platform":"linux-x86_64","supported_build":true,
        "executable_sha256":Sha256::digest(FIXTURE_INTERPRETER).iter().map(|byte| format!("{byte:02x}")).collect::<String>()
    }, "packages":installed,"fetchers_available":false});
    Ok((report, inspection, wheel, source))
}

fn prove(report: &Value, inspection: &Value, wheel: &Path, source: &str) -> io::Result<Value> {
    provenance(
        &serde_json::to_vec(report)?,
        &serde_json::to_vec(inspection)?,
        wheel,
        source,
    )
}

fn generation(root: &Path, id: &str, receipt: &Value) -> io::Result<PathBuf> {
    let dir = directory(root).join(id);
    let python = interpreter(&dir);
    fs::create_dir_all(
        python
            .parent()
            .ok_or_else(|| io::Error::other("Interpreter parent missing"))?,
    )?;
    fs::write(&python, FIXTURE_INTERPRETER)?;
    atomic::write_json(&dir.join("numera-runtime-provenance.json"), receipt)?;
    Ok(python)
}

fn reviewed_metadata() -> io::Result<Vec<u8>> {
    Ok(serde_json::to_vec(&json!({
        "info":{"name":"scrapling","version":VERSION},
        "urls":[{"filename":WHEEL,"yanked":false,
            "url":format!("https://files.pythonhosted.org/packages/{WHEEL}"),
            "digests":{"sha256":SHA256}}]
    }))?)
}

fn staged_generation(root: &Path, receipt: &Value) -> io::Result<(RuntimeEntry, Staging)> {
    let staging = Staging::new(&directory(root), "gen-")?;
    let id = staging
        .path()?
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::other("Fixture generation ID missing"))?;
    generation(root, id, receipt)?;
    Ok((entry(id), staging))
}

#[test]
fn scrapling_recovery_distinguishes_first_install_prerequisite_failure() -> TestResult {
    let mut scratch = Staging::new(&std::env::temp_dir(), "scrapling-bootstrap-recovery-")?;
    let root = scratch.path()?;
    let (report, inspection, wheel, source) = inventory_inputs(root)?;
    let receipt = prove(&report, &inspection, &wheel, &source)?;
    let mut unsupported = inspection["python"].clone();
    unsupported["version"] = "3.10.16".into();
    let failed = apply_with(
        root,
        false,
        || false,
        |_, _| reviewed_metadata(),
        |_, _, _| {
            verify_bootstrap(Ok(serde_json::to_vec(&unsupported)?))?;
            panic!("An unsupported bootstrap reached installation")
        },
        |_, _| panic!("An unsupported bootstrap reached the parser check"),
    )?;
    assert_eq!(failed["health"], "missing");
    assert_eq!(failed["progress"], "failed");
    assert_eq!(failed["blocked_candidates"], json!([]));
    assert!(failed["prerequisite_failure"].is_string());
    assert!(active_generation(&read(root)?).is_none());
    let mut state = read(root)?;
    state.auto_update = true;
    state.last_checked_utc = Some("2020-01-01T00:00:00Z".into());
    assert!(process_metadata(&mut state, reviewed_metadata())?.is_none());
    assert_eq!(state.progress, "failed");
    assert_eq!(state.compatibility_reason, state.prerequisite_failure);
    save(root, &state)?;
    apply_with(
        root,
        true,
        || false,
        |_, _| panic!("Automatic update retried an unresolved prerequisite"),
        |_, _, _| panic!("Automatic update reached a paused bootstrap"),
        |_, _| panic!("Automatic update reached a paused parser"),
    )?;
    let recovered = apply_with(
        root,
        false,
        || false,
        |_, _| reviewed_metadata(),
        |root, _, _| {
            verify_bootstrap(Ok(serde_json::to_vec(&inspection["python"])?))?;
            staged_generation(root, &receipt)
        },
        |_, _| Ok(()),
    )?;
    assert_eq!(recovered["health"], "healthy");
    assert_eq!(recovered["progress"], "current");
    assert!(recovered["prerequisite_failure"].is_null());
    scratch.cleanup()?;
    Ok(())
}

#[test]
fn scrapling_recovery_retries_legacy_first_install_block_only_when_explicit() -> TestResult {
    for reason in [
        "Scrapling requires a supported 64-bit CPython 3.11-3.15 build on Windows or Linux",
        "This Scrapling candidate previously failed validation",
    ] {
        let mut scratch = Staging::new(&std::env::temp_dir(), "scrapling-legacy-recovery-")?;
        let root = scratch.path()?;
        let (report, inspection, wheel, source) = inventory_inputs(root)?;
        let receipt = prove(&report, &inspection, &wheel, &source)?;
        let mut state = ScraplingManifest::default();
        state.auto_update = true;
        state.blocked_candidates.push(VERSION.into());
        state.compatibility_reason = Some(reason.into());
        state.progress = "failed".into();
        fs::create_dir_all(directory(root))?;
        let mut legacy = serde_json::to_value(&state)?;
        legacy
            .as_object_mut()
            .ok_or("Legacy manifest object missing")?
            .remove("prerequisite_failure");
        atomic::write_json(&directory(root).join("manifest.json"), &legacy)?;
        let automatic = apply_with(
            root,
            true,
            || false,
            |_, _| reviewed_metadata(),
            |_, _, _| panic!("Automatic update retried a blocked first installation"),
            |_, _| panic!("Blocked automatic update reached activation"),
        )?;
        assert_eq!(automatic["health"], "missing");
        assert_eq!(automatic["blocked_candidates"], json!([VERSION]));
        let recovered = apply_with(
            root,
            false,
            || false,
            |_, _| reviewed_metadata(),
            |root, _, _| {
                verify_bootstrap(Ok(serde_json::to_vec(&inspection["python"])?))?;
                staged_generation(root, &receipt)
            },
            |_, _| {
                assert!(active_generation(&read(root)?).is_none());
                Ok(())
            },
        )?;
        assert_eq!(recovered["health"], "healthy");
        assert_eq!(recovered["progress"], "current");
        assert_eq!(recovered["blocked_candidates"], json!([]));
        assert_eq!(recovered["auto_update"], true);
        scratch.cleanup()?;
    }
    Ok(())
}

#[test]
fn scrapling_recovery_missing_runtime_can_use_reviewed_release_after_upstream_advances()
-> TestResult {
    let mut scratch = Staging::new(&std::env::temp_dir(), "scrapling-reviewed-recovery-")?;
    let root = scratch.path()?;
    let (report, inspection, wheel, source) = inventory_inputs(root)?;
    let receipt = prove(&report, &inspection, &wheel, &source)?;
    let mut requests = Vec::new();
    let recovered = apply_with(
        root,
        false,
        || false,
        |url, _| {
            requests.push(url.to_owned());
            if url == "https://pypi.org/pypi/scrapling/json" {
                Ok(serde_json::to_vec(
                    &json!({"info":{"name":"scrapling","version":"0.6.0"}}),
                )?)
            } else {
                assert_eq!(
                    url,
                    format!("https://pypi.org/pypi/scrapling/{VERSION}/json")
                );
                reviewed_metadata()
            }
        },
        |root, _, _| staged_generation(root, &receipt),
        |_, _| Ok(()),
    )?;
    assert_eq!(recovered["health"], "healthy");
    assert_eq!(recovered["active_version"], VERSION);
    assert_eq!(recovered["latest_upstream_version"], "0.6.0");
    assert_eq!(requests.len(), 2);
    scratch.cleanup()?;
    Ok(())
}

#[test]
fn scrapling_recovery_preserves_retry_guards_when_metadata_is_not_verified() -> TestResult {
    for prerequisite in [false, true] {
        for damage in ["offline", "hash", "origin", "reviewed-fallback"] {
            let mut scratch = Staging::new(&std::env::temp_dir(), "scrapling-metadata-retry-")?;
            let root = scratch.path()?;
            let mut state = ScraplingManifest::default();
            state.auto_update = true;
            if prerequisite {
                state.prerequisite_failure =
                    Some("Repair the configured Python interpreter".into());
            } else {
                state.blocked_candidates.push(VERSION.into());
            }
            save(root, &state)?;
            let mut requests = 0;
            let rejected = apply_with(
                root,
                false,
                || false,
                |url, _| {
                    requests += 1;
                    if damage == "offline" {
                        return Err(io::ErrorKind::NotConnected.into());
                    }
                    if damage == "reviewed-fallback" && url.ends_with("/scrapling/json") {
                        return Ok(serde_json::to_vec(&json!({
                            "info":{"name":"scrapling","version":"0.6.0"}
                        }))?);
                    }
                    let mut metadata: Value = serde_json::from_slice(&reviewed_metadata()?)?;
                    if damage == "origin" {
                        metadata["urls"][0]["url"] =
                            format!("https://example.invalid/{WHEEL}").into();
                    } else {
                        metadata["urls"][0]["digests"]["sha256"] = "0".repeat(64).into();
                    }
                    Ok(serde_json::to_vec(&metadata)?)
                },
                |_, _, _| panic!("Unverified metadata reached installation: {damage}"),
                |_, _| panic!("Unverified metadata reached activation: {damage}"),
            )?;
            assert_eq!(rejected["health"], "missing");
            assert_eq!(requests, if damage == "reviewed-fallback" { 2 } else { 1 });
            let preserved = read(root)?;
            assert_eq!(preserved.blocked_candidates, state.blocked_candidates);
            assert_eq!(preserved.prerequisite_failure, state.prerequisite_failure);
            apply_with(
                root,
                true,
                || false,
                |_, _| reviewed_metadata(),
                |_, _, _| panic!("Failed manual metadata check released automatic retry"),
                |_, _| panic!("Failed manual metadata check released automatic activation"),
            )?;
            scratch.cleanup()?;
        }
    }
    Ok(())
}

#[test]
fn scrapling_recovery_bootstrap_probe_failures_pause_without_blocking_the_package() -> TestResult {
    for output in [
        Err(io::ErrorKind::NotFound.into()),
        Ok(b"not a Python identity".to_vec()),
    ] {
        let mut scratch = Staging::new(&std::env::temp_dir(), "scrapling-prerequisite-retry-")?;
        let root = scratch.path()?;
        let failed = apply_with(
            root,
            false,
            || false,
            |_, _| reviewed_metadata(),
            |_, _, _| {
                verify_bootstrap(output)?;
                panic!("A failed bootstrap probe reached installation")
            },
            |_, _| panic!("A failed bootstrap probe reached activation"),
        )?;
        assert_eq!(failed["progress"], "failed");
        assert_eq!(failed["blocked_candidates"], json!([]));
        assert!(failed["prerequisite_failure"].is_string());
        scratch.cleanup()?;
    }
    Ok(())
}

#[test]
fn scrapling_recovery_keeps_integrity_blocks_and_cleans_rejected_candidates() -> TestResult {
    for damage in [
        "wheel",
        "installed-python",
        "receipt",
        "interpreter",
        "parser",
    ] {
        let mut scratch = Staging::new(&std::env::temp_dir(), "scrapling-integrity-retry-")?;
        let root = scratch.path()?;
        let (report, inspection, wheel, source) = inventory_inputs(root)?;
        let receipt = prove(&report, &inspection, &wheel, &source)?;
        let mut candidate_path = None;
        let failed = apply_with(
            root,
            false,
            || false,
            |_, _| reviewed_metadata(),
            |root, _, _| {
                if damage == "wheel" {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Wheel hash mismatch",
                    ));
                }
                if damage == "installed-python" {
                    let mut installed = inspection.clone();
                    installed["python"]["version"] = "3.10.16".into();
                    prove(&report, &installed, &wheel, &source)?;
                    panic!("An unsupported installed interpreter was accepted")
                }
                let (entry, staging) = staged_generation(root, &receipt)?;
                let path = staging.path()?;
                candidate_path = Some(path.to_owned());
                if damage == "receipt" {
                    let mut damaged = receipt.clone();
                    damaged["packages"][0]["sha256"] = "0".repeat(64).into();
                    atomic::write_json(&path.join("numera-runtime-provenance.json"), &damaged)?;
                } else if damage == "interpreter" {
                    fs::write(interpreter(path), b"modified runtime interpreter")?;
                }
                Ok((entry, staging))
            },
            |_, _| {
                assert_eq!(damage, "parser", "An invalid runtime reached the parser");
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Fixture parser protocol failed",
                ))
            },
        )?;
        assert_eq!(failed["health"], "missing");
        assert_eq!(failed["progress"], "failed");
        assert_eq!(failed["blocked_candidates"], json!([VERSION]));
        assert!(failed["prerequisite_failure"].is_null());
        assert!(candidate_path.is_none_or(|path| !path.exists()));
        let mut state = read(root)?;
        state.auto_update = true;
        save(root, &state)?;
        apply_with(
            root,
            true,
            || false,
            |_, _| reviewed_metadata(),
            |_, _, _| panic!("Automatic update retried an integrity-blocked candidate"),
            |_, _| panic!("Automatic update activated an integrity-blocked candidate"),
        )?;
        scratch.cleanup()?;
    }
    Ok(())
}

#[test]
fn scrapling_recovery_preserves_lock_cancellation_rollback_and_pinned_ownership() -> TestResult {
    let mut scratch = Staging::new(&std::env::temp_dir(), "scrapling-recovery-lifecycle-")?;
    let root = scratch.path()?;
    let (report, inspection, wheel, source) = inventory_inputs(root)?;
    let receipt = prove(&report, &inspection, &wheel, &source)?;
    let mut state = ScraplingManifest::default();
    state.active_version = Some(VERSION.into());
    state.auto_update = true;
    state.runtimes.extend([entry(BROKEN), entry(PRIOR)]);
    set_generations(&mut state, BROKEN, Some(PRIOR));
    generation(root, PRIOR, &receipt)?;
    save(root, &state)?;
    let pinned_prior = runtime(root, &state, PRIOR)?;
    let cancelled = Cell::new(false);
    let mut candidate_path = None;
    let stopped = apply_with(
        root,
        false,
        || cancelled.get(),
        |_, _| reviewed_metadata(),
        |root, _, _| {
            let observed = std::thread::scope(|scope| scope.spawn(|| status(root)).join())
                .map_err(|_| io::Error::other("Concurrent status panicked"))??;
            assert_eq!(observed["progress"], "installing");
            assert_eq!(observed["generation"], BROKEN);
            let conflict = std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        apply_with(
                            root,
                            false,
                            || false,
                            |_, _| panic!("A concurrent update passed the install lock"),
                            |_, _, _| panic!("A concurrent update reached installation"),
                            |_, _| panic!("A concurrent update reached activation"),
                        )
                    })
                    .join()
            })
            .map_err(|_| io::Error::other("Concurrent update panicked"))?
            .expect_err("The updater lock must exclude concurrent installation");
            assert_eq!(conflict.kind(), io::ErrorKind::WouldBlock);
            let candidate = staged_generation(root, &receipt)?;
            candidate_path = Some(candidate.1.path()?.to_owned());
            Ok(candidate)
        },
        |_, _| {
            assert_eq!(active_generation(&read(root)?), Some(BROKEN));
            cancelled.set(true);
            Ok(())
        },
    )?;
    assert_eq!(stopped["progress"], "cancelled");
    assert_eq!(stopped["generation"], BROKEN);
    assert_eq!(stopped["previous_generation"], PRIOR);
    assert_eq!(stopped["runtimes"].as_array().map(Vec::len), Some(2));
    assert_eq!(stopped["blocked_candidates"], json!([]));
    assert!(candidate_path.is_some_and(|path| !path.exists()));
    assert!(pinned_prior.python().is_file());
    let repaired = apply_with(
        root,
        false,
        || false,
        |_, _| reviewed_metadata(),
        |root, _, _| staged_generation(root, &receipt),
        |_, _| Ok(()),
    )?;
    assert_eq!(repaired["health"], "healthy");
    assert_eq!(repaired["previous_generation"], PRIOR);
    assert_eq!(repaired["auto_update"], true);
    let active = read(root)?;
    let id = active_generation(&active).ok_or("Repaired generation missing")?;
    let pinned_candidate = runtime(root, &active, id)?;
    rollback(root, &pinned_prior)?;
    assert_eq!(active_generation(&read(root)?), Some(id));
    rollback(root, &pinned_candidate)?;
    assert_eq!(active_generation(&read(root)?), Some(PRIOR));
    assert_eq!(status(root)?["health"], "healthy");
    assert!(pinned_candidate.python().is_file());
    assert!(pinned_prior.python().is_file());
    apply_with(
        root,
        false,
        || false,
        |_, _| reviewed_metadata(),
        |_, _, _| panic!("A healthy rolled-back runtime was replaced"),
        |_, _| panic!("A healthy rolled-back runtime was reactivated"),
    )?;
    assert_eq!(read(root)?.blocked_candidates, [VERSION]);
    scratch.cleanup()?;
    Ok(())
}

#[test]
fn scrapling_generation_ids_allow_exact_legacy_and_reject_paths() -> TestResult {
    for valid in [NEW, LEGACY, "runtime-package-one"] {
        validate_generation_id(valid)?;
    }
    for invalid in [
        "",
        "../runtime-okay",
        "runtime-foo/thing",
        "runtime-foo\\thing",
        "runtime-0..1-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "runtime-1.0.0-Aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "runtime-arbitrary.dot",
        "runtime-white space",
        "gen-xyz",
    ] {
        assert_eq!(
            validate_generation_id(invalid).expect_err(invalid).kind(),
            io::ErrorKind::InvalidInput
        );
    }
    assert!(numera_core::storage::paths::safe_id(LEGACY).is_err());
    Ok(())
}

#[test]
fn scrapling_health_and_repair_validate_persisted_consumer_state_before_activation() -> TestResult {
    let mut scratch = Staging::new(&std::env::temp_dir(), "scrapling-runtime-repair-")?;
    let root = scratch.path()?;
    let (report, inspection, wheel, source) = inventory_inputs(root)?;
    let receipt = prove(&report, &inspection, &wheel, &source)?;
    fs::create_dir_all(directory(root))?;
    assert_eq!(status(root)?["health"], "missing");
    let mut state = ScraplingManifest::default();
    state.active_version = Some(VERSION.into());
    state.runtimes.extend([entry(BROKEN), entry(PRIOR)]);
    set_generations(&mut state, BROKEN, Some(PRIOR));
    let prior = generation(root, PRIOR, &receipt)?;
    save(root, &state)?;
    assert_eq!(status(root)?["health"], "broken");
    assert_eq!(status(root)?["available"], false);
    assert!(needs_install(root, &read(root)?));

    assert!(
        checked_activation(root, &state, entry(NEW), |_| panic!(
            "A missing runtime reached the parser check"
        ))
        .is_err()
    );
    let python = generation(root, NEW, &receipt)?;
    assert!(
        checked_activation(root, &state, entry(NEW), |_| Err(io::Error::other(
            "fixture parser failed"
        )))
        .is_err()
    );
    assert_eq!(active_generation(&read(root)?), Some(BROKEN));
    fs::write(&python, b"changed interpreter")?;
    assert!(
        checked_activation(root, &state, entry(NEW), |_| panic!(
            "A modified interpreter reached the parser check"
        ))
        .is_err()
    );
    fs::write(&python, FIXTURE_INTERPRETER)?;
    let next = checked_activation(root, &state, entry(NEW), |loaded| {
        assert_eq!(loaded, python.as_path());
        assert_eq!(active_generation(&read(root)?), Some(BROKEN));
        Ok(())
    })?;
    save(root, &next)?;
    let active = read(root)?;
    assert_eq!(status(root)?["health"], "healthy");
    assert_eq!(status(root)?["available"], true);
    assert!(!needs_install(root, &active));
    let pinned = runtime(root, &active, NEW)?;
    rollback(root, &pinned)?;
    let restored = read(root)?;
    assert_eq!(active_generation(&restored), Some(PRIOR));
    assert_eq!(restored.blocked_candidates, [VERSION]);
    assert_eq!(
        runtime(root, &read(root)?, PRIOR)?.python(),
        prior.as_path()
    );
    assert_eq!(pinned.python(), python.as_path());
    assert_eq!(status(root)?["health"], "healthy");
    scratch.cleanup()?;
    Ok(())
}

#[test]
fn scrapling_inventory_validates_pins_and_keeps_unapproved_upstream_visible() -> TestResult {
    let mut scratch = Staging::new(&std::env::temp_dir(), "scrapling-runtime-inventory-")?;
    let (mut report, mut inspection, wheel, source) = inventory_inputs(scratch.path()?)?;
    let verified = prove(&report, &inspection, &wheel, &source)?;
    assert_eq!(verified["scrapling_version"], "0.5.2");
    assert_eq!(verified["packages"][4]["name"], "scrapling");
    assert_eq!(verified["packages"][4]["sha256"], SHA256);
    assert_eq!(verified["packages"][4]["wheel_filename"], WHEEL);
    assert_eq!(verified["python_implementation"], "cpython");
    assert_eq!(verified["python_version"], "3.12.16");
    assert_eq!(verified["python_abi"], "cpython-312-x86_64-linux-gnu");
    assert_eq!(verified["python_executable_source"], "system_path");
    assert_eq!(verified["platform"], "linux");
    assert_eq!(verified["arch"], "x64");
    assert_eq!(verified["fetchers_available"], false);

    inspection["packages"]["unexpected"] = "1.0".into();
    assert!(prove(&report, &inspection, &wheel, &source).is_err());
    inspection["packages"]
        .as_object_mut()
        .ok_or("Missing installed packages")?
        .remove("unexpected");
    let original = inspection.clone();
    for (field, value) in [
        ("implementation", "pypy"),
        ("system", "Darwin"),
        ("machine", "i386"),
    ] {
        inspection = original.clone();
        inspection["python"][field] = value.into();
        assert_eq!(
            prove(&report, &inspection, &wheel, &source)
                .expect_err(field)
                .kind(),
            io::ErrorKind::Unsupported
        );
    }
    report["install"][0]["download_info"]["archive_info"]["hashes"]["sha256"] =
        "0".repeat(64).into();
    assert!(prove(&report, &original, &wheel, &source).is_err());

    let mut state = ScraplingManifest::default();
    assert!(
        process_metadata(
            &mut state,
            Ok(serde_json::to_vec(
                &json!({"info":{"name":"scrapling","version":"0.6.0"}})
            )?)
        )?
        .is_none()
    );
    assert_eq!(state.latest_upstream_version.as_deref(), Some("0.6.0"));
    assert_eq!(state.progress, "incompatible");
    scratch.cleanup()?;
    Ok(())
}
