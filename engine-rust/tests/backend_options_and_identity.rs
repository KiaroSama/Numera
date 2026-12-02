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

const HTTP_TOKEN: &str = "synthetic-browser-capability-test-token";

use numera_core as core;
#[allow(dead_code)]
#[path = "common/browser_fixture.rs"]
mod browser_fixture;

#[test]
fn owned_launch_passes_prepared_https_proxy_payload_to_the_sdk() -> TestResult {
    use browser::launch::{self, PreparedLaunch};
    use numera_core::{ownership::session::Session, proxy::Proxy};
    let root = fresh();
    let capture = root.path().join("https-launch.json");
    for authenticated in [false, true] {
        let mut profile = profile();
        let mut proxy = json!({"server":"https://127.0.0.1:9"});
        if authenticated {
            proxy["username"] = "fixture-user".into();
            proxy["password"] = "fixture-password".into();
        }
        profile.proxy = Some(Proxy::from_record(&proxy, false).map_err(std::io::Error::other)?);
        let mut command =
            browser_fixture::command(root.path(), "capture", json!({"capture":capture}))?;
        let session = Session::admit(root.path(), &profile.id, "fixture-host")?;
        let mut adapter = launch::open(
            session,
            profile,
            &mut command,
            PreparedLaunch {
                backend: "playwright",
                headless: true,
                extra_args: &[],
                cwd: root.path(),
                home: root.path(),
                country: None,
                relay: None,
                binary_options: Map::new(),
            },
            1000.0,
        )?;
        let frame: Value = serde_json::from_slice(&std::fs::read(&capture)?)?;
        let proxy = &frame["options"]["proxy"];
        let relay = reqwest::Url::parse(
            proxy["server"]
                .as_str()
                .ok_or("No proxy server in launch payload")?,
        )?;
        assert_eq!(relay.scheme(), "http");
        assert_eq!(relay.host_str(), Some("127.0.0.1"));
        assert_ne!(relay.port(), Some(9));
        assert_eq!(
            *proxy,
            json!({"server":relay.as_str().trim_end_matches('/')})
        );
        adapter.finish(std::time::Duration::from_secs(5))?;
    }
    Ok(())
}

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
                HTTP_TOKEN,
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
                .header("authorization", format!("Bearer {HTTP_TOKEN}"))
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
fn camoufox_capabilities_cover_requested_fields_without_claiming_observed_values() -> TestResult {
    let temporary = fresh();
    let mut profile = profile();
    profile.engine = "camoufox".into();
    profile.fingerprint.mac_address_mode = numera_core::models::MacAddressMode::Manual;
    profile.fingerprint.mac_address = Some("02:00:00:00:00:01".into());
    profile.fingerprint.device_name = Some("synthetic-desktop".into());
    let requested = serde_json::to_value(&profile.fingerprint)?;
    let report = serde_json::to_value(browser::options::backend_capability_report(
        &profile, "camoufox",
    )?)?;
    for key in requested
        .as_object()
        .ok_or("Fingerprint is not an object")?
        .keys()
    {
        assert!(
            report["fields"].get(key).is_some(),
            "Requested Camoufox fingerprint field {key} has no capability disposition"
        );
    }
    for (status, fields) in [
        ("applied", &["os"][..]),
        (
            "partial",
            &[
                "device",
                "user_agent",
                "platform",
                "screen_width",
                "screen_height",
                "viewport_width",
                "viewport_height",
                "hardware_concurrency",
                "webgl_vendor",
                "webgl_renderer",
                "locale",
                "timezone",
                "languages",
                "is_mobile",
                "seed",
                "fonts",
                "cameras",
                "microphones",
                "speakers",
                "os_version",
                "max_touch_points",
                "device_pixel_ratio",
            ][..],
        ),
        (
            "unsupported",
            &[
                "ch_platform",
                "chrome_version",
                "device_memory",
                "webrtc",
                "canvas",
                "audio",
                "font_mode",
                "geolocation",
                "do_not_track",
                "client_rects",
                "webgl_image",
                "media_mode",
                "device_model",
                "mac_address_mode",
                "mac_address",
                "device_name",
            ][..],
        ),
    ] {
        for field in fields {
            let support = &report["fields"][field];
            assert_eq!(support["status"], status, "Camoufox field {field}");
            if status != "applied" {
                assert!(
                    support["reason"]
                        .as_str()
                        .is_some_and(|reason| !reason.is_empty())
                );
            }
            assert!(support.get("effective_value").is_none());
        }
    }
    assert_eq!(serde_json::to_value(&profile.fingerprint)?, requested);
    ProfileRepo::new(temporary.path().into(), None).save(profile, 1000.0)?;
    assert_eq!(
        Http::new(temporary.path()).request(
            "GET",
            "/api/profiles/browser-source/capabilities",
            Value::Null,
        ),
        report,
    );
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

const CAMOUFOX_DESKTOP_ONLY: &str = "Camoufox requires a Windows, macOS, or Linux desktop profile";

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn cli(root: &Path, args: &[&str]) -> TestResult<numera_core::ownership::capture::Output> {
    use numera_core::ownership::capture::{self, Limits};
    use std::{process::Command, time::Duration};

    capture::run(
        Command::new(env!("CARGO_BIN_EXE_numera-engine"))
            .arg("--data-dir")
            .arg(root)
            .env_remove("NUMERA_PASSWORD")
            .env_remove("NUMERA_NATIVE_SUPERVISE")
            .env_remove("NUMERA_NATIVE_JOB_GATE")
            .env("NUMERA_LOG_DIR", root.join("logs"))
            .args(args),
        Limits {
            wall: Duration::from_secs(30),
            idle: Duration::from_secs(30),
            bytes: 1024 * 1024,
            cleanup: Duration::from_secs(5),
        },
    )
    .map_err(Into::into)
}

fn assert_cli_refusal(root: &Path, args: &[&str]) -> TestResult {
    let output = cli(root, args)?;
    assert_eq!(
        output.exit,
        1,
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout)?,
        json!({"ok":false,"error":CAMOUFOX_DESKTOP_ONLY})
    );
    Ok(())
}

fn store_profile(root: &Path, id: &str, os: &str, engine: &str) -> TestResult {
    let record = json!({"id":id,"name":id,"os":os,"engine":engine,"seed":42});
    let profile = conversion::to_engine(&record, 1000.0).map_err(std::io::Error::other)?;
    ProfileRepo::new(root.into(), None).save(profile, 1000.0)?;
    Ok(())
}

fn stored_views(root: &Path, id: &str) -> std::io::Result<[Vec<u8>; 2]> {
    let read = |dir: &str| std::fs::read(root.join(dir).join(format!("{id}.json")));
    Ok([read("profiles")?, read("dashboard")?])
}

#[test]
fn cli_create_refuses_camoufox_android_without_saving() -> TestResult {
    let root = fresh();
    assert_cli_refusal(
        root.path(),
        &[
            "create", "New", "--engine", "camoufox", "--os", "android", "--json",
        ],
    )?;
    assert!(
        ProfileRepo::new(root.path().into(), None)
            .list(1000.0)?
            .is_empty()
    );
    Ok(())
}

#[test]
fn cli_edit_refuses_changes_to_legacy_camoufox_android() -> TestResult {
    let root = fresh();
    store_profile(root.path(), "legacy", "Android", "camoufox")?;
    let before = stored_views(root.path(), "legacy")?;
    assert_cli_refusal(root.path(), &["edit", "legacy", "--notes", "New", "--json"])?;
    assert_eq!(stored_views(root.path(), "legacy")?, before);
    Ok(())
}

#[test]
fn cli_edit_does_not_accept_engine_switches() -> TestResult {
    let root = fresh();
    store_profile(root.path(), "mobile", "Android", "playwright")?;
    let before = stored_views(root.path(), "mobile")?;
    let output = cli(
        root.path(),
        &["edit", "mobile", "--engine", "camoufox", "--json"],
    )?;
    assert_ne!(output.exit, 0);
    assert!(String::from_utf8_lossy(&output.stderr).contains("--engine"));
    assert_eq!(stored_views(root.path(), "mobile")?, before);
    Ok(())
}

#[test]
fn cli_bulk_create_refuses_camoufox_android_without_saving() -> TestResult {
    let root = fresh();
    assert_cli_refusal(
        root.path(),
        &[
            "bulk-create",
            "--count",
            "2",
            "--engine",
            "camoufox",
            "--os",
            "windows",
            "--os",
            "android",
            "--json",
        ],
    )?;
    let human = cli(
        root.path(),
        &[
            "bulk-create",
            "--count",
            "1",
            "--engine",
            "camoufox",
            "--os",
            "android",
        ],
    )?;
    assert_eq!(human.exit, 1);
    assert_eq!(
        String::from_utf8_lossy(&human.stdout).trim(),
        CAMOUFOX_DESKTOP_ONLY
    );
    assert!(
        ProfileRepo::new(root.path().into(), None)
            .list(1000.0)?
            .is_empty()
    );
    Ok(())
}

#[test]
fn cli_apply_refuses_camoufox_android_without_updating_any_profile() -> TestResult {
    let root = fresh();
    store_profile(root.path(), "a-desktop", "Windows", "playwright")?;
    store_profile(root.path(), "b-mobile", "Android", "playwright")?;
    let desktop = stored_views(root.path(), "a-desktop")?;
    let mobile = stored_views(root.path(), "b-mobile")?;
    assert_cli_refusal(
        root.path(),
        &[
            "apply",
            "a-desktop",
            "b-mobile",
            "--engine",
            "camoufox",
            "--yes",
            "--json",
        ],
    )?;
    assert_eq!(stored_views(root.path(), "a-desktop")?, desktop);
    assert_eq!(stored_views(root.path(), "b-mobile")?, mobile);
    Ok(())
}

fn assert_http_refusal(status: axum::http::StatusCode, response: &Value) {
    assert_eq!(
        status,
        axum::http::StatusCode::UNPROCESSABLE_ENTITY,
        "{response}"
    );
    assert_eq!(response["detail"], CAMOUFOX_DESKTOP_ONLY);
    assert_eq!(response["capability_report"]["requested_os"], "android");
    assert_eq!(response["capability_report"]["compatible"], false);
    assert!(response["capability_report"]["effective_os"].is_null());
}

#[test]
fn http_batch_create_refuses_camoufox_android_without_saving_any_profile() -> TestResult {
    let root = fresh();
    let api = Http::new(root.path());
    let (status, response) = api.request_status(
        "POST",
        "/api/profiles/batch",
        json!({"profiles":[
            {"name":"Desktop","engine":"camoufox","os":"Windows"},
            {"name":"Mobile","engine":"camoufox","os":"Android"}
        ]}),
    );
    assert_http_refusal(status, &response);
    assert!(
        ProfileRepo::new(root.path().into(), None)
            .list(1000.0)?
            .is_empty()
    );
    Ok(())
}

#[test]
fn http_bulk_update_refuses_camoufox_android_without_updating_any_profile() -> TestResult {
    let root = fresh();
    store_profile(root.path(), "a-desktop", "Windows", "playwright")?;
    store_profile(root.path(), "b-mobile", "Android", "playwright")?;
    let desktop = stored_views(root.path(), "a-desktop")?;
    let mobile = stored_views(root.path(), "b-mobile")?;
    let (status, response) = Http::new(root.path()).request_status(
        "POST",
        "/api/profiles/bulk",
        json!({"ids":["a-desktop","b-mobile"],"patch":{"engine":"camoufox"}}),
    );
    assert_http_refusal(status, &response);
    assert_eq!(stored_views(root.path(), "a-desktop")?, desktop);
    assert_eq!(stored_views(root.path(), "b-mobile")?, mobile);
    Ok(())
}

#[test]
fn stdio_mcp_create_reports_backend_refusal_without_saving() -> TestResult {
    let root = fresh();
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
        "name":"create","arguments":{"name":"Mobile","engine":"camoufox","os":"android"}
    }});
    let mut input = std::io::Cursor::new(numera_core::mcp::encode(&request)?);
    let mut output = Vec::new();
    numera_core::mcp_command::serve(
        Path::new(env!("CARGO_BIN_EXE_numera-engine")),
        Some(root.path()),
        None,
        &mut input,
        &mut output,
    )?;
    let response: Value = serde_json::from_slice(&output)?;
    let result = &response["result"];
    assert_eq!(result["_meta"]["exitCode"], 1, "{response}");
    let text = result["content"][0]["text"]
        .as_str()
        .ok_or("MCP text missing")?;
    assert_eq!(
        serde_json::from_str::<Value>(text)?,
        json!({"ok":false,"error":CAMOUFOX_DESKTOP_ONLY})
    );
    assert!(
        ProfileRepo::new(root.path().into(), None)
            .list(1000.0)?
            .is_empty()
    );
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
