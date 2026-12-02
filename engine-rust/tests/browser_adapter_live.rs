use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use numera_core::browser::runtime::Runtime as BrowserRuntime;
use numera_core::http::application::router_with_browser;
use numera_core::{
    browser::{
        admission, cookies,
        launch::{self, PreparedLaunch},
    },
    http::application::{SessionApplication, router_with_sessions},
    models::{Fingerprint, Profile},
    ownership::{claims, registry::Registry},
};
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, process::Command, sync::Arc, time::Duration};
use tower::ServiceExt;
#[cfg(target_os = "linux")]
#[path = "common/browser_forced_shutdown.rs"]
mod browser_forced_shutdown;
#[path = "common/browser_logs.rs"]
mod browser_logs;
#[path = "common/browser_tls_proxy.rs"]
mod browser_tls_proxy;
mod common;
#[path = "common/hint_site.rs"]
mod hint_site;
#[path = "common/identity_live.rs"]
mod identity_live;

fn assert_page(view: &Value, fingerprint: &Fingerprint, config: &Value, secure: bool) {
    assert_eq!(view["platform"], fingerprint.platform);
    assert_eq!(view["cores"], fingerprint.hardware_concurrency);
    assert_eq!(view["languages"], json!(fingerprint.languages));
    assert_eq!(view["userAgent"], fingerprint.user_agent);
    if secure || !fingerprint.is_mobile {
        assert_eq!(view["width"], fingerprint.viewport_width);
        assert_eq!(view["height"], fingerprint.viewport_height);
    }
    let data = &view["userAgentData"];
    if !secure {
        assert!(
            data.is_null(),
            "Blank page unexpectedly exposed secure-context UAData"
        );
        return;
    }
    if config["hasUaData"] == false {
        assert!(data.is_null(), "iOS exposed navigator.userAgentData");
    } else {
        for (key, expected) in [
            ("brands", &config["uaBrands"]),
            ("platform", &config["uaPlatform"]),
            ("platformVersion", &config["platformVersion"]),
            ("architecture", &config["architecture"]),
            ("model", &config["deviceModel"]),
            ("mobile", &config["isMobile"]),
            ("uaFullVersion", &config["fullVersion"]),
        ] {
            assert_eq!(&data[key], expected, "Page hint {key}");
        }
        assert_eq!(data["bitness"], "64");
        assert_eq!(data["wow64"], false);
    }
}

fn assert_wire(
    site: &hint_site::HintSite,
    prefix: &str,
    config: &Value,
) -> Result<(), Box<dyn std::error::Error>> {
    let first = site.headers(&format!("{prefix}/first"))?;
    let second = site.headers(&format!("{prefix}/second"))?;
    let resource = site.headers(&format!("{prefix}/resource"))?;
    if config["hasUaData"] == false {
        assert!(first.is_empty(), "iOS sent first-request hints");
        assert!(second.is_empty(), "iOS sent hints after Accept-CH");
        assert!(resource.is_empty(), "iOS subresource sent hints");
    } else {
        assert_eq!(
            first.keys().map(String::as_str).collect::<Vec<_>>(),
            ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform"],
            "High entropy hints were sent before Accept-CH"
        );
        for key in ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform"] {
            assert_eq!(first.get(key), second.get(key), "Low hint changed: {key}");
        }
        for (key, value) in [
            ("sec-ch-ua-platform", &config["uaPlatform"]),
            ("sec-ch-ua-platform-version", &config["platformVersion"]),
            ("sec-ch-ua-arch", &config["architecture"]),
            ("sec-ch-ua-model", &config["deviceModel"]),
        ] {
            let expected = serde_json::to_string(value)?;
            assert_eq!(second.get(key), Some(&expected), "Wire hint {key}");
        }
        let mobile = if config["isMobile"] == true {
            "?1"
        } else {
            "?0"
        };
        assert_eq!(
            second.get("sec-ch-ua-mobile").map(String::as_str),
            Some(mobile)
        );
        assert_eq!(
            second.get("sec-ch-ua-bitness").map(String::as_str),
            Some("\"64\"")
        );
        assert_eq!(
            second.get("sec-ch-ua-wow64").map(String::as_str),
            Some("?0")
        );
    }
    Ok(())
}

fn assert_html_snapshot(
    adapter: &mut numera_core::browser::adapter::Adapter,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut site = hint_site::HintSite::new()?;
    let origin = site.url("")?;
    assert_eq!(
        adapter.call(
            "navigate",
            Map::from_iter([("url".into(), site.url("/extract")?.into())]),
            Duration::from_secs(35),
        )?["navigated"],
        true,
    );
    let prepared = adapter.call(
        "evaluate",
        Map::from_iter([("expression".into(), r#"() => {
            document.body.innerHTML = '<main id="extraction-fixture"><p class="selected" data-snapshot-only="attribute">selected-value</p><span hidden>hidden-markup</span><pre id="snapshot-tail"></pre></main>';
            document.querySelector('#snapshot-tail').textContent = '🙂ع'.repeat(2048);
            return document.documentElement.outerHTML;
        }"#.into())]),
        Duration::from_secs(10),
    )?;
    let expected = prepared["value"]
        .as_str()
        .ok_or("Snapshot fixture HTML missing")?;
    let snapshot =
        |adapter: &mut numera_core::browser::adapter::Adapter, origin: &str, max: usize| {
            adapter.call(
                "html-snapshot",
                Map::from_iter([
                    ("origin".into(), origin.into()),
                    ("max_bytes".into(), max.into()),
                ]),
                Duration::from_secs(10),
            )
        };
    let full = snapshot(
        adapter,
        &origin,
        numera_core::integrations::worker_protocol::MAX_HTML,
    )?;
    assert_eq!(full["html"], expected);
    assert_eq!(full["truncated"], false);
    assert!(expected.starts_with("<html"));
    assert!(
        expected
            .contains(r#"<p class="selected" data-snapshot-only="attribute">selected-value</p>"#)
    );
    assert!(expected.contains("<span hidden"));
    assert!(expected.contains("hidden-markup"));
    // Cut inside a four-byte character as well as at small ASCII budgets.
    // The RPC must return HTML bytes, not an ARIA tree or a lossy UTF-8 prefix.
    let unicode = expected
        .find('🙂')
        .ok_or("Snapshot Unicode fixture missing")?;
    for max in [1, 128, unicode + 1] {
        let bounded = snapshot(adapter, &origin, max)?;
        let html = bounded["html"]
            .as_str()
            .ok_or("Bounded snapshot HTML missing")?;
        assert!(html.len() <= max);
        assert_eq!(html, &expected[..expected.floor_char_boundary(max)]);
        assert_eq!(bounded["truncated"], true);
    }
    let refused = snapshot(adapter, "https://outside-authorized-origin.invalid", 1024)?;
    assert!(
        refused["error"]
            .as_str()
            .is_some_and(|error| error.contains("authorized origin"))
    );
    assert!(refused.get("html").is_none());
    let usable = adapter.call(
        "evaluate",
        Map::from_iter([(
            "expression".into(),
            "() => [location.origin, document.querySelector('p.selected').textContent]".into(),
        )]),
        Duration::from_secs(10),
    )?;
    assert_eq!(usable["value"], json!([origin, "selected-value"]));
    assert_eq!(snapshot(adapter, &origin, 128)?["truncated"], true);
    assert_eq!(
        adapter.call(
            "navigate",
            Map::from_iter([("url".into(), "about:blank".into())]),
            Duration::from_secs(35),
        )?["navigated"],
        true,
    );
    site.finish()?;
    Ok(())
}

fn close_live_adapter(
    adapter: &mut numera_core::browser::adapter::Adapter,
) -> std::io::Result<Option<i32>> {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let observed = (|| {
        let response = adapter.call("close", Map::new(), Duration::from_secs(5))?;
        if response["closing"] != true {
            return Err(std::io::Error::other(
                "Live browser close was not acknowledged",
            ));
        }
        loop {
            if let Some(code) = adapter.settled_exit()? {
                return Ok(Some(code));
            }
            // Preserve time for finish to settle receipts and join I/O workers.
            if deadline.saturating_duration_since(std::time::Instant::now())
                <= Duration::from_secs(2)
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "Live browser did not close within its observation budget",
                ));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    })();
    adapter.finish(deadline.saturating_duration_since(std::time::Instant::now()))?;
    observed
}

fn assert_https_proxy(
    backend: &str,
    script: &std::path::Path,
    fingerprint: &Value,
) -> Result<(), Box<dyn std::error::Error>> {
    for authenticated in [false, true] {
        eprintln!("Browser stage: private-CA HTTPS proxy authenticated={authenticated}");
        let temporary = common::TempDirectory::new("native-browser-tls-proxy")?;
        let root = temporary.path();
        let mut server = browser_tls_proxy::Fixture::new(authenticated)?;
        let proxy = server.proxy()?;
        let mut relay = numera_core::network::relay::Relay::start_with_ca_pem(
            &proxy,
            server.ca_pem().as_bytes(),
        )?;
        let endpoint = relay.url()?;
        let mut profile = Profile::from_record(&json!({
            "id":"a", "name":"TLS fixture", "engine":backend,
            "created_at":1000.0, "updated_at":1000.0, "fingerprint":fingerprint,
            "startup_urls":["about:blank"],
        }))?;
        profile.proxy = Some(proxy);
        std::fs::create_dir_all(root.join("profiles"))?;
        std::fs::write(root.join("profiles/a.json"), serde_json::to_vec(&profile)?)?;
        let (session, profile) =
            admission::current(root, "a", "fixture", "fixture-host", None, 1000.0)?;
        let mut command = Command::new(script);
        command.env("NUMERA_ADAPTER_LOG_DIR", root.join("logs"));
        let mut adapter = launch::open(
            session,
            profile,
            &mut command,
            PreparedLaunch {
                backend,
                headless: true,
                extra_args: &[],
                cwd: root,
                home: root,
                country: None,
                relay: Some(&endpoint),
                binary_options: Map::new(),
            },
            1000.0,
        )?;
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            assert_eq!(
                adapter.call(
                    "navigate",
                    Map::from_iter([("url".into(), browser_tls_proxy::URL.into())]),
                    Duration::from_secs(35)
                )?["navigated"],
                true
            );
            let observed = adapter.call(
                "evaluate",
                Map::from_iter([(
                    "expression".into(),
                    "() => document.querySelector('#proxy-proof')?.textContent".into(),
                )]),
                Duration::from_secs(10),
            )?;
            assert_eq!(observed["value"], browser_tls_proxy::MARKER);
            server.verify();
            Ok(())
        })();
        let settled = close_live_adapter(&mut adapter);
        let relay_closed = relay.close(Duration::from_secs(5));
        let server_closed = server.finish();
        assert_eq!(
            settled?,
            Some(0),
            "TLS browser fixture did not close normally"
        );
        relay_closed?;
        server_closed?;
        result?;
        assert!(matches!(claims::read(root, "a"), claims::Claim::Absent));
        temporary.cleanup()?;
    }
    Ok(())
}

fn camoufox_observation(view: &Value) -> Value {
    for key in ["userAgent", "platform"] {
        assert!(
            view[key].as_str().is_some_and(|value| !value.is_empty()),
            "Missing Camoufox observation: {key}"
        );
    }
    assert!(
        view["userAgent"]
            .as_str()
            .is_some_and(|value| value.contains("Firefox/"))
    );
    assert!(view["cores"].as_u64().is_some_and(|value| value > 0));
    assert!(
        view["languages"]
            .as_array()
            .is_some_and(|value| !value.is_empty())
    );
    json!({"userAgent":view["userAgent"],"platform":view["platform"],"cores":view["cores"],"languages":view["languages"]})
}

fn assert_camoufox_reopen(
    root: &std::path::Path,
    script: &std::path::Path,
    previous: &Value,
    saved_identity: &[u8],
) -> Result<(), Box<dyn std::error::Error>> {
    eprintln!("Browser stage: Camoufox persisted identity and fresh-worker observed replay");
    let (session, profile) =
        admission::current(root, "a", "fixture-reopen", "fixture-host", None, 1000.0)?;
    let mut command = Command::new(script);
    command.env("NUMERA_ADAPTER_LOG_DIR", root.join("replay-logs"));
    let mut adapter = launch::open(
        session,
        profile,
        &mut command,
        PreparedLaunch {
            backend: "camoufox",
            headless: true,
            extra_args: &[],
            cwd: root,
            home: root,
            country: None,
            relay: None,
            binary_options: Map::new(),
        },
        1000.0,
    )?;
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let observed = adapter.call("inspect", Map::new(), Duration::from_secs(10))?;
        assert_eq!(&camoufox_observation(&observed), previous);
        assert!(
            std::fs::read(root.join("user-data/a/.numera-effective-identity.json"))?
                == saved_identity,
            "Camoufox replay replaced its persisted identity"
        );
        Ok(())
    })();
    let settled = close_live_adapter(&mut adapter);
    assert_eq!(
        settled?,
        Some(0),
        "Camoufox replay fixture did not close normally"
    );
    result?;
    assert!(matches!(claims::read(root, "a"), claims::Claim::Absent));
    Ok(())
}

#[test]
#[ignore = "requires explicitly selected SDK and installed browser in the hosted live tier"]
fn selected_sdk_opens_real_persistent_context_in_native_owned_tree()
-> Result<(), Box<dyn std::error::Error>> {
    let backend = std::env::var("NUMERA_NATIVE_LIVE_ENGINE")
        .map_err(|_| "Selected live backend is required")?;
    let script = std::env::var_os("NUMERA_BROWSER_RUNTIME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            option_env!("CARGO_BIN_EXE_numera-browser-runtime").map(std::path::PathBuf::from)
        })
        .ok_or("Native Rust SDK runtime is required")?;
    let uses_page_script = matches!(backend.as_str(), "playwright" | "patchright");
    #[cfg(target_os = "linux")]
    if uses_page_script {
        browser_forced_shutdown::forced_shutdown_does_not_release_claim_while_browser_survives(
            &backend, &script,
        )?;
    }
    let document: Value = serde_json::from_str(include_str!("fixtures/init-script.json"))?;
    let cases = document["cases"]
        .as_array()
        .ok_or("Identity cases missing")?;
    let selected: Vec<_> = cases
        .iter()
        .filter(|case| {
            case["input"]["seed"] == 1 && (uses_page_script || case["input"]["os"] == "windows")
        })
        .collect();
    assert_eq!(selected.len(), if uses_page_script { 5 } else { 1 });
    if uses_page_script {
        let desktop = selected
            .iter()
            .find(|case| case["input"]["os"] == "windows")
            .ok_or("Windows proxy fixture missing")?;
        assert_https_proxy(&backend, &script, &desktop["input"])?;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    for case in selected {
        let fingerprint = Fingerprint::from_record(&case["input"])?;
        eprintln!("Browser stage: profile {}", fingerprint.os);
        let temporary = common::TempDirectory::new("native-browser-live")?;
        let root = temporary.path();
        let mut command = Command::new(&script);
        command.env("NUMERA_ADAPTER_LOG_DIR", root.join("logs"));
        let profile = Profile::from_record(&json!({
            "id":"a", "name":"fixture", "engine":backend,
            "created_at":1000.0, "updated_at":1000.0, "fingerprint":case["input"],
            "startup_urls":["invalid-fixture-url", "about:blank"],
        }))?;
        std::fs::create_dir_all(root.join("profiles"))?;
        std::fs::write(root.join("profiles/a.json"), serde_json::to_vec(&profile)?)?;
        let (session, profile) =
            admission::current(root, "a", "fixture", "fixture-host", None, 1000.0)?;
        eprintln!("Browser stage: native launch");
        let opened = launch::open(
            session,
            profile,
            &mut command,
            PreparedLaunch {
                backend: &backend,
                headless: true,
                extra_args: &[],
                cwd: root,
                home: root,
                country: None,
                relay: None,
                binary_options: Map::new(),
            },
            1000.0,
        );
        let mut adapter = match opened {
            Ok(adapter) => adapter,
            Err(error) => {
                if let Ok(entries) = std::fs::read_dir(root.join("logs")) {
                    for entry in entries.flatten().take(8) {
                        let path = entry.path();
                        if std::fs::metadata(&path).is_ok_and(|meta| meta.len() <= 65_536)
                            && let Ok(content) = std::fs::read_to_string(path)
                        {
                            eprintln!("Sanitized adapter startup diagnostics:\n{content}");
                        }
                    }
                }
                return Err(error.into());
            }
        };
        let mut camoufox_replay = None;
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            assert_eq!(
                claims::state(&claims::read(root, "a"), "fixture-host"),
                claims::State::Busy
            );
            assert_eq!(
                adapter.call(
                    "navigate",
                    Map::from_iter([("url".into(), "about:blank".into())]),
                    Duration::from_secs(35)
                )?["navigated"],
                true
            );
            let view = adapter.call("inspect", Map::new(), Duration::from_secs(10))?;
            if backend == "camoufox" {
                // This is a selected-field fresh-worker check. It does not
                // claim frame/worker coverage or a Manager process restart.
                camoufox_replay = Some((
                    camoufox_observation(&view),
                    std::fs::read(root.join("user-data/a/.numera-effective-identity.json"))?,
                ));
            }
            for (expression, expected) in [
                (
                    "() => 18446744073709551616n",
                    serde_json::from_str::<Value>("18446744073709551616")?,
                ),
                (
                    "() => { const value = {answer:42}; return [value,value]; }",
                    json!([{"answer":42},{"answer":42}]),
                ),
                (
                    "() => new BigInt64Array([-1n,9223372036854775807n])",
                    json!([-1, 9223372036854775807i64]),
                ),
                (
                    "() => new URL('https://fixture.test/a/b;params?query=1#fragment')",
                    json!([
                        "https",
                        "fixture.test",
                        "/a/b",
                        "params",
                        "query=1",
                        "fragment"
                    ]),
                ),
            ] {
                let result = adapter.call(
                    "evaluate",
                    Map::from_iter([("expression".into(), expression.into())]),
                    Duration::from_secs(10),
                )?;
                assert_eq!(result["evaluated"], true);
                assert_eq!(result["value"], expected, "Live SDK value: {expression}");
            }
            if uses_page_script {
                assert_page(&view, &fingerprint, &case["config"], false);
            }
            assert!(
                view["userAgent"]
                    .as_str()
                    .is_some_and(|agent| agent.starts_with("Mozilla/5.0"))
            );
            assert!(view["cores"].as_u64().is_some_and(|cores| cores > 0));
            if uses_page_script {
                for new_page in [false, true] {
                    eprintln!("Browser stage: loopback new_page={new_page}");
                    // A fresh origin is required for each first-request timing assertion.
                    let mut site = hint_site::HintSite::new()?;
                    let prefix = if new_page { "/new" } else { "/initial" };
                    for suffix in ["/first", "/second"] {
                        eprintln!("Browser stage: loopback navigation {suffix}");
                        assert_eq!(
                            adapter.call(
                                "navigate",
                                Map::from_iter([
                                    ("url".into(), site.url(&format!("{prefix}{suffix}"))?.into()),
                                    ("new_page".into(), (new_page && suffix == "/first").into()),
                                ]),
                                Duration::from_secs(35)
                            )?["navigated"],
                            true
                        );
                        if suffix == "/first" {
                            eprintln!("Browser stage: strict CSP document-start identity");
                            identity_live::verify(&mut adapter, &case["config"])?;
                            if !new_page && fingerprint.os == "windows" {
                                identity_live::memory_growth(&mut adapter)?;
                            }
                        }
                    }
                    eprintln!("Browser stage: wire assertions");
                    assert_wire(&site, prefix, &case["config"])?;
                    eprintln!("Browser stage: secure page inspection");
                    let view = adapter.call("inspect", Map::new(), Duration::from_secs(10))?;
                    assert_page(&view, &fingerprint, &case["config"], true);
                    eprintln!("Browser stage: site cleanup");
                    site.finish()?;
                    eprintln!("Browser stage: loopback finished");
                }
            }
            if fingerprint.os == "windows" {
                eprintln!("Browser stage: authorized HTML snapshot and bounded refusal");
                assert_html_snapshot(&mut adapter)?;
            }
            eprintln!("Browser stage: isolated cookie roundtrip");
            assert!(cookies::read(&mut adapter)?.is_empty());
            let cookie = json!({"name":"fixture", "value":"synthetic", "domain":".fixture.test", "path":"/", "expires":-1.0, "httpOnly":true, "secure":false, "sameSite":"Lax"});
            assert_eq!(
                adapter.call(
                    "cookies-add",
                    Map::from_iter([("cookies".into(), json!([cookie]))]),
                    Duration::from_secs(10)
                )?["added"],
                true
            );
            let rows = cookies::read(&mut adapter)?;
            assert_eq!(rows.len(), 1);
            for (key, expected) in cookie.as_object().ok_or("Cookie fixture missing")? {
                if key == "expires" {
                    assert_eq!(rows[0][key].as_f64(), Some(-1.0), "Session cookie expiry");
                } else {
                    assert_eq!(&rows[0][key], expected, "Cookie field {key}");
                }
            }
            // Persistent expiry must stay inside each engine's lifetime cap.
            // Assert before close to distinguish SDK rejection from restart loss.
            let expires = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs()
                + 86_400;
            let persistent = json!({"name":"persistent-fixture", "value":"synthetic", "domain":".fixture.test", "path":"/", "expires":expires as f64, "httpOnly":true, "secure":false, "sameSite":"Lax"});
            assert_eq!(
                adapter.call(
                    "cookies-add",
                    Map::from_iter([("cookies".into(), json!([persistent.clone()]))]),
                    Duration::from_secs(10)
                )?["added"],
                true
            );
            let rows = cookies::read(&mut adapter)?;
            assert_eq!(rows.len(), 2, "Persistent cookie was rejected before close");
            let saved = rows
                .iter()
                .find(|row| row["name"] == "persistent-fixture")
                .ok_or("Persistent cookie was rejected before close")?;
            for (key, expected) in persistent.as_object().ok_or("Persistent fixture missing")? {
                if key == "expires" {
                    assert_eq!(
                        saved[key].as_f64(),
                        Some(expires as f64),
                        "Persistent cookie expiry before close"
                    );
                } else {
                    assert_eq!(
                        &saved[key], expected,
                        "Persistent cookie field {key} before close"
                    );
                }
            }
            assert_eq!(
                adapter.call("cookies-clear", Map::new(), Duration::from_secs(10))?["cleared"],
                true
            );
            assert!(cookies::read(&mut adapter)?.is_empty());
            assert!(root.join("user-data/a").is_dir());
            Ok(())
        })();
        let cleanup = if result.is_ok() {
            let registry = Arc::new(Registry::new(root.into(), "fixture-host".into(), None)?);
            let foreign = Registry::new(root.into(), "fixture-host".into(), None)?;
            // Transfer the existing admitted SDK owner; no second lease can be acquired.
            let transferred = registry.retain_browser("a", adapter);
            transferred?;
            assert!(registry.owns("a")?);
            assert!(registry.running("a")?);
            assert!(!foreign.stop("a", Duration::from_secs(10))?);
            runtime.block_on(async {
                let app = router_with_sessions(
                    root.into(),
                    "fixture-api",
                    "",
                    None,
                    "fixture-host",
                    SessionApplication {
                        installed: BTreeMap::from([(backend.clone(), true)]),
                        sessions: registry.clone(),
                    },
                )
                .await?;
                let response = tokio::time::timeout(
                    Duration::from_secs(20),
                    app.oneshot(
                        Request::post("/api/profiles/a/stop")
                            .header("authorization", "Bearer fixture-api")
                            .body(Body::empty())?,
                    ),
                )
                .await??;
                assert_eq!(
                    response.status().as_u16(),
                    200,
                    "Actual browser HTTP stop failed"
                );
                let bytes = tokio::time::timeout(
                    Duration::from_secs(5),
                    to_bytes(response.into_body(), 65_536),
                )
                .await??;
                let record: Value = serde_json::from_slice(&bytes)?;
                assert_eq!(record["id"], "a");
                assert_eq!(record["status"], "stopped");
                Ok::<_, Box<dyn std::error::Error>>(())
            })?;
            assert!(!registry.owns("a")?);
            assert!(registry.shutdown(Duration::from_secs(10)).is_empty());
            Ok(())
        } else {
            adapter.finish(Duration::from_secs(10))
        };
        if result.is_err() || cleanup.is_err() {
            for entry in std::fs::read_dir(root.join("logs"))? {
                let path = entry?.path();
                if std::fs::metadata(&path)?.len() <= 65_536 {
                    eprintln!(
                        "Sanitized adapter diagnostics:\n{}",
                        std::fs::read_to_string(path)?
                    );
                }
            }
        }
        cleanup?;
        result?;
        assert!(matches!(claims::read(root, "a"), claims::Claim::Absent));
        let content = browser_logs::inspect(
            root,
            &[
                "browser_spawn",
                "browser_hello",
                "browser_open",
                "browser_cookies_read",
                "browser_cookies_read",
                "browser_cookies_read",
                "browser_cookies_read",
                "browser_close",
                "browser_settle",
            ],
        )?;
        assert!(content.contains("Persistent context opened"));
        assert!(content.contains("Finished exit=0"));
        assert!(
            !content.contains("[WARNING]"),
            "SDK configuration emitted a warning"
        );
        if let Some((observed, saved)) = camoufox_replay {
            assert_camoufox_reopen(root, &script, &observed, &saved)?;
        }
        temporary.cleanup()?;
    }
    let temporary = common::TempDirectory::new("native-cookie-http-live")?;
    let root = temporary.path();
    std::fs::create_dir_all(root.join("dashboard"))?;
    std::fs::write(
        root.join("dashboard/a.json"),
        serde_json::to_vec(
            &json!({"id":"a", "name":"fixture", "seed":42, "engine":backend, "startupUrls":"about:blank"}),
        )?,
    )?;
    let registry = Arc::new(Registry::new(root.into(), "fixture-host".into(), None)?);
    let browser = BrowserRuntime {
        adapter: script,
        cwd: root.into(),
        home: root.into(),
        logs: root.join("logs"),
        country: None,
        relay: None,
        binary_options: Default::default(),
        registry: None,
        deployment: None,
    };
    let result = runtime.block_on(async {
        let app = router_with_browser(root.into(), "fixture-api", "", None, "fixture-host",
            SessionApplication { installed:BTreeMap::from([(backend.clone(),true)]), sessions:registry.clone() }, Some(browser.clone())).await?;
        // A far-future literal is capped/rejected by current browser engines,
        // so it cannot prove preservation of the imported persistent jar.
        let expires = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?.as_secs() + 86_400;
        let cookie = json!({"name":"persistent-fixture", "value":"synthetic", "domain":".fixture.test", "path":"/", "expires":expires as f64, "secure":false, "httpOnly":true, "sameSite":"Lax"});
        for (step, (method, route, payload, status)) in [
            ("POST", "/cookies", Some(json!({"cookies":[cookie.clone()],"clear":true})),200),
            ("GET", "/cookies", None,200),
            ("POST", "/launch", Some(json!({"headless":true})),200),
            ("POST", "/launch", Some(json!({"headless":true})),200),
            ("GET", "/cookies", None,409),
            ("POST", "/stop", None,200),
            ("POST", "/cookies", Some(json!({"cookies":[],"clear":true})),500),
            ("GET", "/cookies", None,200),
        ].into_iter().enumerate() {
            eprintln!("Browser stage: actual HTTP {method} {route}");
            let mut request = Request::builder().method(method).uri(format!("/api/profiles/a{route}")).header("authorization","Bearer fixture-api");
            let body = match payload { Some(payload) => { request=request.header("content-type","application/json"); Body::from(serde_json::to_vec(&payload)?) }, None=>Body::empty() };
            let response=tokio::time::timeout(Duration::from_secs(120),app.clone().oneshot(request.body(body)?)).await??;
            assert_eq!(response.status().as_u16(),status,"{method} {route}");
            let bytes=tokio::time::timeout(Duration::from_secs(5),to_bytes(response.into_body(),65536)).await??;
            let result:Value=serde_json::from_slice(&bytes)?;
            if method=="GET" && status==200 {
                assert_eq!(result["cookies"], json!([cookie.clone()]),
                    "Persistent jar changed on HTTP restart/read at step {step} (empty-import refusal occurs at step 6)");
                assert!(!registry.owns("a")?);
            }
            if route=="/launch" { assert_eq!(result["status"],"running"); assert!(registry.owns("a")?); }
        }
        Ok::<_,Box<dyn std::error::Error>>(())
    });
    let failed = registry.shutdown(Duration::from_secs(10));
    assert!(failed.is_empty(), "Actual HTTP lifecycle cleanup failed");
    drop(registry);
    result?;
    assert!(matches!(claims::read(root, "a"), claims::Claim::Absent));
    let repo = numera_core::storage::repo::ProfileRepo::open(root.into(), None, None)?;
    let config = numera_core::storage::config::ConfigStore::new(root.into());
    let installed = BTreeMap::from([(backend.clone(), true)]);
    let profiles = numera_core::cli::profile_commands::Profiles {
        repo: &repo,
        config: &config,
        installed: &installed,
        host: "fixture-host",
    };
    eprintln!("Browser stage: actual native foreground CLI launch and controlled close");
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs_f64();
    let outcome = profiles.launch(
        &browser,
        numera_core::cli::launch_commands::LaunchOptions {
            reference: "a",
            engine: Some(&backend),
            headless: true,
            time,
        },
        || true,
    )?;
    assert_eq!(outcome.exit, 0);
    assert_eq!(outcome.payload["engine"], backend);
    assert_eq!(outcome.payload["id"], "a");
    assert!(
        matches!(claims::read(root, "a"), claims::Claim::Absent),
        "Foreground CLI retained its settled claim"
    );
    temporary.cleanup()?;
    Ok(())
}
