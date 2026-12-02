#![cfg(all(
    feature = "native-browser",
    feature = "native-product",
    feature = "test-support"
))]

use numera_core as core;
use numera_core::browser::{adapter::Adapter, effective_identity};
use serde_json::{Map, Value, json};
use std::{fs, path::Path, process::Command, time::Duration};

mod common;
#[allow(dead_code)]
#[path = "common/browser_fixture.rs"]
mod fixture;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn resources(root: &Path) -> TestResult<Map<String, Value>> {
    let profile = core::conversion::to_engine(
        &json!({"id":"a", "name":"Identity fixture", "engine":"camoufox", "os":"Windows", "seed":42}),
        1000.0,
    )?;
    core::storage::repo::ProfileRepo::new(root.into(), None).save(profile, 1000.0)?;
    let resource = root.join("camoufox");
    fs::create_dir_all(resource.join("fonts"))?;
    fs::write(
        resource.join("fonts/fixture.ttf"),
        b"Fixture font, never rendered",
    )?;
    fs::write(resource.join("properties.json"), b"[]")?;
    fs::write(
        resource.join("application.ini"),
        b"[App]\nVersion=158.0.1\nBuildID=20261101000000\n",
    )?;
    let binary = resource.join(if cfg!(windows) {
        "camoufox.exe"
    } else {
        "camoufox"
    });
    fs::write(
        &binary,
        b"Fixture browser, never executed by the vendor transport",
    )?;
    for os in ["linux", "macos", "windows"] {
        let folder = resource.join("fontconfig").join(os);
        fs::create_dir_all(&folder)?;
        fs::write(
            folder.join("fonts.conf"),
            b"<fontconfig><dir prefix=\"cwd\">fonts</dir></fontconfig>",
        )?;
    }
    Ok(json!({
        "user_data_dir":root.join("user-data/a"), "executable_path":binary,
        "profile_id":"a", "profile_seed":42, "os":"windows",
        "headless":true, "exclude_addons":["UBO"], "locale":"en-US"
    })
    .as_object()
    .ok_or("Options object missing")?
    .clone())
}

fn stored_path(root: &Path) -> std::path::PathBuf {
    root.join("user-data/a/.numera-effective-identity.json")
}

fn launches(root: &Path) -> TestResult<Vec<Value>> {
    if !root.join("driver/vendor-requests.jsonl").exists() {
        return Ok(Vec::new());
    }
    Ok(fixture::requests(root)?
        .into_iter()
        .filter(|request| request["method"] == "launchPersistentContext")
        .collect())
}

fn open(root: &Path, options: &Map<String, Value>) -> TestResult<std::io::Result<()>> {
    let mut command = fixture::worker(root, "camoufox", "normal")?;
    let mut adapter = Adapter::spawn(
        root,
        "a",
        "identity-fixture-host",
        &mut command,
        Duration::from_secs(10),
    )?;
    let result = adapter.open(
        "camoufox",
        options.clone(),
        Vec::new(),
        Duration::from_secs(30),
    );
    if result.is_ok() {
        adapter.call("close", Map::new(), Duration::from_secs(5))?;
    }
    adapter.finish(Duration::from_secs(10))?;
    Ok(result)
}

fn config(request: &Value) -> TestResult<Value> {
    let mut chunks = request["params"]["env"]
        .as_array()
        .ok_or("Vendor environment missing")?
        .iter()
        .filter_map(|entry| {
            entry["name"]
                .as_str()?
                .strip_prefix("CAMOU_CONFIG_")
                .map(|index| (index.parse::<usize>(), entry["value"].as_str()))
        })
        .map(|(index, value)| Ok((index?, value.ok_or("Configuration chunk missing")?)))
        .collect::<TestResult<Vec<_>>>()?;
    chunks.sort_by_key(|(index, _)| *index);
    Ok(serde_json::from_str(
        &chunks
            .into_iter()
            .map(|(_, value)| value)
            .collect::<String>(),
    )?)
}

fn refused_without_mutation(root: &Path, options: &Map<String, Value>) -> TestResult {
    let before = fs::read(stored_path(root))?;
    let count = launches(root)?.len();
    let error = open(root, options)?.expect_err("Incompatible identity reached browser launch");
    assert!(error.to_string().contains("profiles identity regenerate"));
    assert_eq!(fs::read(stored_path(root))?, before);
    assert_eq!(
        launches(root)?.len(),
        count,
        "Refusal launched a persistent context"
    );
    Ok(())
}

fn identity_cli(root: &Path, operation: &str) -> TestResult<Value> {
    let output = core::ownership::capture::run(
        Command::new(env!("CARGO_BIN_EXE_numera-engine"))
            .arg("--data-dir")
            .arg(root)
            .args(["profiles", "identity", operation, "a", "--json"])
            .env_remove("NUMERA_PASSWORD")
            .env("NUMERA_LOG_DIR", root.join("logs")),
        core::ownership::capture::Limits {
            wall: Duration::from_secs(20),
            idle: Duration::from_secs(20),
            bytes: 1024 * 1024,
            cleanup: Duration::from_secs(5),
        },
    )?;
    assert_eq!(
        output.exit, 0,
        "Identity inspection/regeneration must stay available"
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[test]
fn camoufox_replay_is_bound_to_selected_engine_and_resource_generation() -> TestResult {
    let temporary = common::TempDirectory::new("camoufox-identity-generation")?;
    let root = temporary.path();
    let options = resources(root)?;
    open(root, &options)??;
    let first = fs::read(stored_path(root))?;
    let first_launches = launches(root)?;
    let first_config = config(first_launches.last().ok_or("Initial launch missing")?)?;
    open(root, &options)??;
    assert_eq!(fs::read(stored_path(root))?, first);
    let replayed = launches(root)?;
    assert_eq!(
        config(replayed.last().ok_or("Replay launch missing")?)?,
        first_config
    );

    let application = root.join("camoufox/application.ini");
    let old_application = fs::read(&application)?;
    fs::write(
        &application,
        b"[App]\nVersion=159.0.1\nBuildID=20261201000000\n",
    )?;
    refused_without_mutation(root, &options)?;
    fs::write(&application, old_application)?;
    fs::write(
        root.join("camoufox/properties.json"),
        br#"[{"property":"fixture:new-capability","type":"str"}]"#,
    )?;
    refused_without_mutation(root, &options)?;

    let directory = root.join("user-data/a");
    effective_identity::regenerate_effective_identity(&directory, "a")?;
    let before_regeneration = effective_identity::load_effective_identity(&directory, "a")?
        .ok_or("Previous complete identity must remain readable")?;
    let original: Value = serde_json::from_slice(&first)?;
    assert_eq!(
        before_regeneration.salt,
        original["salt"].as_u64().ok_or("Salt missing")?
    );
    open(root, &options)??;
    let regenerated = effective_identity::load_effective_identity(&directory, "a")?
        .ok_or("Regenerated identity missing")?;
    assert_ne!(regenerated.salt, before_regeneration.salt);
    open(root, &options)??;
    assert_eq!(
        effective_identity::load_effective_identity(&directory, "a")?,
        Some(regenerated),
    );
    temporary.cleanup()?;
    Ok(())
}

#[test]
fn unsupported_and_legacy_generations_require_explicit_regeneration() -> TestResult {
    let temporary = common::TempDirectory::new("camoufox-identity-migration")?;
    let root = temporary.path();
    let options = resources(root)?;
    open(root, &options)??;
    let original = fs::read(stored_path(root))?;
    for legacy in [false, true] {
        let mut record: Value = serde_json::from_slice(&original)?;
        if legacy {
            record["resolved_fields"]
                .as_object_mut()
                .ok_or("Fields missing")?
                .remove("generation");
        } else {
            record["generator_version"] = "unsupported-fixture-generator".into();
        }
        fs::write(stored_path(root), serde_json::to_vec(&record)?)?;
        assert!(
            effective_identity::load_effective_identity(&root.join("user-data/a"), "a")?.is_some()
        );
        refused_without_mutation(root, &options)?;
        let inspected = identity_cli(root, "show")?;
        assert_eq!(inspected["migration_status"], "requires_migration");
        assert_eq!(inspected["resolved_fields"], record["resolved_fields"]);
        assert_eq!(identity_cli(root, "regenerate")?["pending"], true);
        open(root, &options)??;
    }
    temporary.cleanup()?;
    Ok(())
}
