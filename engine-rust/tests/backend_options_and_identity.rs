#![cfg(all(
    feature = "test-support",
    feature = "native-product",
    feature = "native-browser"
))]

use browser::{effective_identity::*, sdk::fingerprint::Model};
use numera_core::{browser, conversion, models::Profile, storage::repo::ProfileRepo};
use serde_json::{Map, Number, json};
mod common;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path, sync::Arc};
use tower::ServiceExt;
struct Http {
    runtime: tokio::runtime::Runtime,
    app: Router,
}
impl Http {
    fn new(root: &Path) -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("browser contract");
        let sessions = Arc::new(
            numera_core::ownership::registry::Registry::new(
                root.into(),
                "source-browser-host".into(),
                None,
            )
            .expect("browser contract"),
        );
        let app = runtime
            .block_on(numera_core::http::application::router_with_dashboard(
                root.into(),
                "",
                "",
                None,
                "source-browser-host",
                numera_core::http::application::SessionApplication {
                    installed: BTreeMap::new(),
                    sessions,
                },
                (None, None),
            ))
            .expect("browser contract");
        Self { runtime, app }
    }
    fn request(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, payload) = self.request_status(method, path, body);
        assert_eq!(
            status,
            axum::http::StatusCode::OK,
            "HTTP {status}: {payload}"
        );
        payload
    }
    fn request_status(
        &self,
        method: &str,
        path: &str,
        body: Value,
    ) -> (axum::http::StatusCode, Value) {
        self.runtime.block_on(async {
            let request = Request::builder()
                .method(method)
                .uri(path)
                .header("content-type", "application/json")
                .body(Body::from(if body.is_null() {
                    Vec::new()
                } else {
                    serde_json::to_vec(&body).expect("browser contract")
                }))
                .expect("browser contract");
            let response = self
                .app
                .clone()
                .oneshot(request)
                .await
                .expect("browser contract");
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024)
                .await
                .expect("browser contract");
            let payload = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                panic!(
                    "HTTP {status} did not return JSON: {}",
                    String::from_utf8_lossy(&bytes)
                )
            });
            (status, payload)
        })
    }
}

fn profile() -> Profile {
    conversion::to_engine(
        &json!({"id":"browser-source", "name":"Browser source", "os":"windows", "seed":42}),
        1000.0,
    )
    .expect("valid source profile")
}

fn fresh() -> common::TempDirectory {
    common::TempDirectory::new("source-browser").expect("browser contract")
}

#[test]
fn ordinary_chromium_launches_request_sandboxing() -> std::io::Result<()> {
    for backend in ["playwright", "patchright", "cloak"] {
        let options =
            browser::options::build(&profile(), backend, "fixture", true, &[], &[], None)?;
        assert_eq!(options["chromium_sandbox"], true, "{backend}");
        assert!(
            !options["args"]
                .as_array()
                .expect("SDK launch arguments array")
                .contains(&json!("--no-sandbox"))
        );
    }
    Ok(())
}

#[test]
fn explicit_no_sandbox_switch_disables_the_vendor_sandbox_option() -> std::io::Result<()> {
    use browser::sdk::{launch_request, persistent_options};
    let ordinary = json!({"userDataDir":"fixture"});
    for backend in ["playwright", "patchright", "cloak"] {
        assert_eq!(
            launch_request(backend, ordinary.as_object().expect("SDK options object"))?.options["chromiumSandbox"],
            true
        );
    }
    assert!(
        launch_request(
            "camoufox",
            ordinary.as_object().expect("SDK options object")
        )?
        .options
        .get("chromiumSandbox")
        .is_none()
    );
    for switch in ["--no-sandbox", "--no-sandbox=false"] {
        let explicit = json!({"userDataDir":"fixture", "args":[switch]});
        let translated = launch_request(
            "playwright",
            explicit.as_object().expect("SDK options object"),
        )?;
        assert_eq!(translated.options["chromiumSandbox"], false);
        assert_eq!(translated.options["args"], json!([]));
        let mut conflicting = explicit;
        conflicting["chromiumSandbox"] = true.into();
        assert!(
            launch_request(
                "playwright",
                conflicting.as_object().expect("SDK options object")
            )
            .is_err()
        );
    }
    for backend in ["playwright", "patchright", "cloak"] {
        let options = browser::options::build(
            &profile(),
            backend,
            "fixture",
            true,
            &["--no-sandbox=false".into()],
            &[],
            None,
        )?;
        assert_eq!(
            persistent_options(options.as_object().expect("SDK options object")).is_ok(),
            backend != "cloak"
        );
        assert_eq!(options["chromium_sandbox"], false, "{backend}");
        assert!(
            !options["args"]
                .as_array()
                .expect("SDK launch arguments array")
                .contains(&json!("--no-sandbox=false"))
        );
    }
    let options = json!({"user_data_dir":"fixture", "chromiumSandbox":true});
    assert_eq!(
        persistent_options(options.as_object().expect("SDK options object"))?["chromiumSandbox"],
        true
    );
    let invalid = json!({"user_data_dir":"fixture", "chromium_sandbox":"true"});
    assert!(persistent_options(invalid.as_object().expect("SDK options object")).is_err());
    Ok(())
}

#[test]
fn camoufox_reports_legacy_mobile_without_remapping_it() -> std::io::Result<()> {
    use browser::options::{backend_capability_report, build, validate_backend};
    let mut profile = profile();
    profile.fingerprint.os = "android".into();
    profile.fingerprint.is_mobile = true;
    let report = backend_capability_report(&profile, "camoufox")?;
    let json = serde_json::to_value(report)?;
    assert_eq!(json["engine_family"], "firefox");
    assert_eq!(json["requested_os"], "android");
    assert!(json["effective_os"].is_null());
    assert_eq!(json["migration_status"], "requires_migration");
    assert!(validate_backend(&profile, "camoufox").is_err());
    assert!(build(&profile, "camoufox", "fixture", true, &[], &[], None).is_err());
    assert_eq!(profile.fingerprint.os, "android");
    assert!(validate_backend(&profile, "playwright")?.compatible);
    profile.fingerprint.os = "windows".into();
    assert!(validate_backend(&profile, "camoufox").is_err());
    profile.fingerprint.is_mobile = false;
    profile.fingerprint.os = "unknown".into();
    assert!(validate_backend(&profile, "camoufox").is_err());
    for os in ["windows", "macos", "linux"] {
        profile.fingerprint.os = os.into();
        assert!(validate_backend(&profile, "camoufox")?.compatible);
        let options = build(&profile, "camoufox", "fixture", true, &[], &[], None)?;
        assert_eq!(options["os"], os);
        assert!(options.get("chromium_sandbox").is_none());
    }
    Ok(())
}

#[test]
fn legacy_camoufox_mobile_stays_readable_but_http_refuses_launch_and_writes()
-> Result<(), Box<dyn std::error::Error>> {
    use axum::http::StatusCode;
    use numera_core::{conversion::to_engine, storage::repo::ProfileRepo};
    let root = fresh();
    let legacy = to_engine(
        &json!({"id":"legacy", "name":"Legacy", "os":"Android", "engine":"camoufox"}),
        1000.0,
    )
    .map_err(std::io::Error::other)?;
    ProfileRepo::new(root.path().into(), None).save(legacy, 1000.0)?;
    let api = Http::new(root.path());
    let rows = api.request("GET", "/api/profiles", serde_json::Value::Null);
    assert_eq!(rows[0]["migration_status"], "requires_migration");
    assert_eq!(rows[0]["os"], "Android");
    for (method, path, body) in [
        ("POST", "/api/profiles/legacy/launch", json!({})),
        ("PUT", "/api/profiles/legacy", json!({"name":"Unchanged"})),
        (
            "POST",
            "/api/profiles",
            json!({"name":"New", "os":"Android", "engine":"camoufox"}),
        ),
    ] {
        let (status, response) = api.request_status(method, path, body);
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(response["capability_report"]["requested_os"], "android");
        assert_eq!(response["capability_report"]["compatible"], false);
    }
    let repaired = api.request(
        "PUT",
        "/api/profiles/legacy",
        json!({"engine":"playwright"}),
    );
    assert_eq!(repaired["os"], "Android");
    assert!(repaired.get("migration_status").is_none());
    Ok(())
}

#[test]
fn effective_identity_survives_preparation_and_profile_backup()
-> Result<(), Box<dyn std::error::Error>> {
    let root = fresh();
    let restored = fresh();
    let archive = fresh();
    let destination = archive.path().join("identity.zip");
    let profile = conversion::to_engine(
        &json!({"id":"identity", "name":"Identity", "engine":"camoufox", "seed":42}),
        1000.0,
    )
    .map_err(std::io::Error::other)?;
    let path = root.path().join("user-data/identity");
    let repo = ProfileRepo::new(root.path().to_owned(), None);
    repo.save(profile, 1000.0)?;
    let model = Model::embedded()?;
    let conditions = BTreeMap::from([
        ("browser".into(), "firefox".into()),
        ("os".into(), "Windows".into()),
    ]);
    let prepared = |dir: &std::path::Path| -> std::io::Result<EffectiveIdentityRecord> {
        let input = identity_preparation(dir, "identity", &Number::from(42))?;
        if let Some(record) = input.replay() {
            return Ok(record.clone());
        }
        let model_fields = model.generate_seeded(&conditions, input.generator_seed())?;
        input.persist(Map::from_iter([("config".into(), model_fields)]))
    };
    let initial = prepared(&path)?;
    assert_eq!(initial, prepared(&path)?);
    let backup = repo
        .backup("identity", &destination, "fixture-host")?
        .expect("backup created");
    ProfileRepo::new(restored.path().to_owned(), None).restore(
        &backup,
        false,
        "fixture-host",
        1000.0,
    )?;
    assert_eq!(
        initial,
        prepared(&restored.path().join("user-data/identity"))?
    );
    let copy = ProfileRepo::new(restored.path().to_owned(), None).restore(
        &backup,
        true,
        "fixture-host",
        1000.0,
    )?;
    let copied =
        load_effective_identity(&restored.path().join("user-data").join(&copy.id), &copy.id)?
            .expect("copied identity");
    assert_eq!(copied.profile_id, copy.id);
    assert_eq!(copied.resolved_fields, initial.resolved_fields);
    regenerate_effective_identity(&path, "identity")?;
    assert_eq!(
        load_effective_identity(&path, "identity")?,
        Some(initial.clone())
    );
    let next = prepared(&path)?;
    assert_ne!(initial.salt, next.salt);
    assert_eq!(initial.created_at, next.created_at);
    assert_eq!(next, prepared(&path)?);
    let other = identity_preparation(
        &root.path().join("user-data/other"),
        "other",
        &Number::from(42),
    )?;
    assert_ne!(
        other.generator_seed(),
        identity_preparation(&path, "identity", &Number::from(42))?.generator_seed()
    );
    Ok(())
}
