#![cfg(feature = "test-support")]

use numera_core::{
    integrations::scrapling_updates::{RuntimeEntry, ScraplingManifest, testing::*},
    storage::{archive_paths::Staging, atomic},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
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
