use super::{browser, profile};
use serde_json::json;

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
    let root = super::fresh();
    let legacy = to_engine(
        &json!({"id":"legacy", "name":"Legacy", "os":"Android", "engine":"camoufox"}),
        1000.0,
    )
    .map_err(std::io::Error::other)?;
    ProfileRepo::new(root.path().into(), None).save(legacy, 1000.0)?;
    let api = super::http::Http::new(root.path());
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
