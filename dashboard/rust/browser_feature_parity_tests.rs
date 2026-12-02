use super::*;

pub(super) struct Fixture {
    definitions: Vec<Value>,
    runs: Vec<Value>,
    scrapling: Value,
    cancelled_extraction: Option<String>,
    retained: Value,
    expired: bool,
}

impl Default for Fixture {
    fn default() -> Self {
        Self {
            definitions: vec![],
            runs: vec![],
            cancelled_extraction: None,
            retained: Value::Null,
            expired: false,
            scrapling: json!({"schema_version":1,"enabled":true,"available":true,"installed_version":"1.0","active_version":"1.0","latest_upstream_version":"2.0","known_good_version":"1.0","auto_update":false,"progress":"available","blocked_candidates":[],"runtimes":[],"active_generation":"fixture-old","previous_generation":null,"last_checked_utc":"2026-12-01T00:00:00Z","compatibility_reason":"Fixture ready","capabilities":{"page_html":true,"firefox":"parser_only","cdp_attach":false,"http_isolated":true,"request_recording":false,"retention":false,"ad_blocking":false,"shares_browser_identity":false}}),
        }
    }
}

impl Fixture {
    pub(super) fn answer(&mut self, call: &Recorded) -> Option<JsValue> {
        let body = &call.body;
        let value = match (call.method.as_str(), call.path.as_str()) {
            ("GET", "/api/profiles/alpha/capabilities") => {
                json!({"engine_family":"firefox","compatible":true,"migration_status":"current","requested_os":"windows","effective_os":"windows","fields":{"os":{"status":"applied"}}})
            }
            ("GET", "/api/profiles/alpha/effective-identity") => Value::Null,
            ("POST", "/api/profiles/alpha/effective-identity/regenerate") => {
                json!({"pending":true,"profile_id":"alpha"})
            }
            ("GET", "/api/providers/numera-core-v2") => {
                json!({"status":"missing","contract_major":2,"reason":"Fixture binary missing"})
            }
            ("GET", "/api/profiles/alpha/pages") => {
                json!({"profile_id":"alpha","session_generation":7,"pages":[{"profile_id":"alpha","session_generation":7,"page_ref":"pg_fixture_a","origin":"https://example.org","title":"Fixture page","active":true}]})
            }
            ("GET", "/api/integrations/scrapling/status") => self.scrapling.clone(),
            ("POST", "/api/integrations/scrapling/updates/check") => json!({"ok":true}),
            ("POST", "/api/integrations/scrapling/updates/apply") => {
                self.scrapling["installed_version"] = json!("2.0");
                self.scrapling["active_version"] = json!("2.0");
                self.scrapling["progress"] = json!("current");
                self.scrapling["health"] = json!("healthy");
                self.scrapling["available"] = json!(true);
                self.scrapling.clone()
            }
            ("PUT", "/api/integrations/scrapling/updates/config") => {
                self.scrapling["auto_update"] = body["auto_update"].clone();
                self.scrapling.clone()
            }
            ("POST", "/api/integrations/scrapling/extract") => {
                let cancelled = self.cancelled_extraction.as_deref() == body["job_id"].as_str();
                json!({"schema_version":1,"job_id":body["job_id"],"status":if cancelled { "cancelled" } else { "succeeded" },"rows":if cancelled { json!([]) } else { json!([["<strong>Fixture extracted text</strong>"]]) },"warnings":[],"truncated":false,"runtime_version":"2.0"})
            }
            ("POST", path)
                if path.starts_with("/api/integrations/scrapling/extractions/")
                    && path.ends_with("/cancel") =>
            {
                let job_id = path
                    .trim_start_matches("/api/integrations/scrapling/extractions/")
                    .trim_end_matches("/cancel");
                self.cancelled_extraction = Some(job_id.into());
                return Some(response(
                    json!({"job_id":job_id,"cancel_requested":true}),
                    202,
                ));
            }
            ("GET", "/api/workflows") => json!({"workflows":self.definitions}),
            ("POST", "/api/workflows") => {
                self.definitions.push(body.clone());
                json!({"workflow":body})
            }
            ("GET", "/api/workflows/runs") => json!({"runs":self.runs}),
            ("GET", "/api/workflows/runs/retained-run/results") if !self.expired => {
                self.retained.clone()
            }
            ("POST", "/api/workflows/runs/retained-run/export") if !self.expired => {
                let format = s(body, "format");
                let content = if format == "csv" {
                    "profile_id,step_index,rows\r\n\"alpha\",0,\"[[\"\"<b>Selected text</b>\"\"]]\"\r\n".into()
                } else {
                    self.retained["artifacts"].to_string()
                };
                json!({"format":format,"content":content,"count":1,"workflow_revision":2,"run_id":"retained-run"})
            }
            (
                _,
                "/api/workflows/runs/retained-run/results"
                | "/api/workflows/runs/retained-run/export",
            ) => {
                return Some(response(
                    json!({"code":"result_expired","error":"Fixture expired"}),
                    410,
                ));
            }
            ("POST", path) if path.starts_with("/api/workflows/") && path.ends_with("/run") => {
                let run = json!({"run_id":"fixture-run","workflow_id":self.definitions[0]["id"],"status":"queued","outcome":null});
                self.runs.push(run.clone());
                run
            }
            ("POST", "/api/workflows/runs/fixture-run/cancel") => {
                self.runs[0]["status"] = json!("completed");
                self.runs[0]["outcome"] = json!("cancelled");
                self.runs[0].clone()
            }
            _ => return None,
        };
        Some(response(value, 200))
    }
}

#[wasm_bindgen_test]
async fn help_opens_from_navigation_and_palette_and_copies_the_wallet() {
    let _h = mount(Engine::default(), false).await;
    click(".ps-navitem[data-id=help]").await;
    assert!(visible().contains("Help & Documentation"));
    click("[data-action=nav][data-id=profiles]").await;
    click("[data-action=commands]").await;
    input("#command-query", "Go to Help");
    assert!(visible().contains("Go to Help"));
    click("[data-action=command]").await;
    let text = visible();
    assert!(text.contains("Thank you for using Numera Browser. If this project saves you time or helps your work, optional donations help support ongoing maintenance and signed releases."));
    let donate = include_str!("../../README.md")
        .split_once("## Donate")
        .unwrap()
        .1;
    for (_, address) in donate.lines().filter_map(|line| line.split_once('`')) {
        let address = address.split('`').next().unwrap();
        assert!(text.contains(address), "Missing wallet address {address}");
    }
    assert_eq!(
        document()
            .query_selector_all(".ps-donate-table [data-action=copy-text]")
            .unwrap()
            .length(),
        8
    );

    let navigator = window().navigator();
    let clipboard = Reflect::get(navigator.as_ref(), &JsValue::from_str("clipboard")).unwrap();
    let method = JsValue::from_str("writeText");
    let original = Reflect::get(&clipboard, &method).unwrap();
    let captured = Rc::new(RefCell::new(None));
    let writes = captured.clone();
    let write = Closure::<dyn FnMut(String) -> js_sys::Promise>::new(move |value| {
        *writes.borrow_mut() = Some(value);
        js_sys::Promise::resolve(&JsValue::UNDEFINED)
    });
    assert!(Reflect::set(&clipboard, &method, write.as_ref()).unwrap());
    click(".ps-donate-table [data-action=copy-text]").await;
    let copied = captured.take();
    let toast = visible().contains("Copied.");
    assert!(Reflect::set(&clipboard, &method, &original).unwrap());
    assert_eq!(
        copied.as_deref(),
        Some("bc1qmth5m03pu5hujw5xw5jmywam3jj3sqwqupesdt")
    );
    assert!(toast, "Copy success must be visible");
}

#[wasm_bindgen_test]
async fn camoufox_editor_refuses_android_and_regenerates_stored_identity_on_confirmation() {
    let mut e = Engine::default();
    e.profiles[0]["engine"] = json!("camoufox");
    let h = mount(e, false).await;
    open().await;
    until(|| visible().contains("No persisted identity reported")).await;
    click("[data-action=tab][data-id=fingerprint]").await;
    assert!(!exists("[data-id='editor|os|Android']"));
    assert!(edit("editor", "os", "Android").is_err());
    click("[data-action=identity-regenerate]").await;
    assert!(
        !h.engine
            .borrow()
            .calls
            .iter()
            .any(|c| c.path.ends_with("/regenerate"))
    );
    click("[data-action=confirm]").await;
    until(|| visible().contains("Regeneration queued")).await;
    assert!(!visible().contains("private-seed") && !visible().contains("private-salt"));
}

#[wasm_bindgen_test]
async fn missing_scrapling_bootstrap_can_be_retried_only_after_explicit_confirmation() {
    let mut engine = Engine::default();
    engine.parity.scrapling["active_version"] = Value::Null;
    engine.parity.scrapling["installed_version"] = Value::Null;
    engine.parity.scrapling["health"] = json!("missing");
    engine.parity.scrapling["available"] = json!(false);
    engine.parity.scrapling["progress"] = json!("blocked");
    engine.parity.scrapling["latest_upstream_version"] = json!("0.5.2");
    engine.parity.scrapling["blocked_candidates"] = json!(["0.5.2"]);
    engine.parity.scrapling["compatibility_reason"] =
        json!("Install a supported Python interpreter and retry");
    let h = mount(engine, false).await;
    click("[data-action=nav][data-id=engines]").await;
    until(|| visible().contains("Install a supported Python interpreter and retry")).await;
    assert!(exists("[data-action=scrapling-apply]:not([disabled])"));
    click("[data-action=scrapling-apply]").await;
    assert!(visible().contains("Repair Scrapling"));
    assert!(
        !h.engine
            .borrow()
            .calls
            .iter()
            .any(|call| { call.path == "/api/integrations/scrapling/updates/apply" })
    );
    click("[data-action=confirm]").await;
    until(|| visible().contains("healthy")).await;
    assert_eq!(
        h.engine
            .borrow()
            .calls
            .iter()
            .filter(|call| {
                call.method == "POST" && call.path == "/api/integrations/scrapling/updates/apply"
            })
            .count(),
        1
    );
}

#[wasm_bindgen_test]
async fn scrapling_repairs_the_runtime_and_submits_chromium_page_controls() {
    let mut engine = Engine::default();
    engine.profiles[0]["status"] = json!("running");
    engine.profiles[0]["engine"] = json!("patchright");
    engine.profiles[1]["status"] = json!("running");
    engine.profiles[1]["engine"] = json!("camoufox");
    engine.parity.scrapling["active_version"] = json!("0.5.2");
    engine.parity.scrapling["health"] = json!("broken");
    engine.parity.scrapling["available"] = json!(false);
    engine.parity.scrapling["capabilities"]["cdp_attach_runtime_ready"] = json!(true);
    let h = mount(engine, false).await;
    click("[data-action=nav][data-id=engines]").await;
    until(|| visible().contains("broken") && visible().contains("0.5.2")).await;
    assert!(visible().contains("Repair runtime"));
    click("[data-action=scrapling-apply]").await;
    click("[data-action=confirm]").await;
    until(|| visible().contains("healthy")).await;
    input("#parity-extract_profile", "alpha");
    click("[data-action=parity-pages][data-id=alpha]").await;
    assert!(visible().contains("https://example.org · Fixture page"));
    input("#parity-extract_page", "pg_fixture_a");
    input("#parity-extract_selector", "main");
    assert!(exists("option[value=cdp_attach]:not([disabled])"));
    input("#parity-extract_mode", "cdp_attach");
    for key in ["extract_links", "extract_adaptive", "extract_new_context"] {
        click(&format!("[data-action=scrapling-toggle][data-id={key}]")).await;
    }
    click("[data-action=scrapling-extract]").await;
    let called = h.engine.borrow().calls.iter().any(|call| {
        call.path == "/api/integrations/scrapling/extract"
            && call.body["mode"] == "cdp_attach"
            && call.body["page_ref"] == "pg_fixture_a"
            && call.body["origin"] == "https://example.org"
            && call.body["extract_links"] == true
            && call.body["adaptive"] == true
            && call.body["new_context"] == true
    });
    assert!(called);
    input("#parity-extract_profile", "bravo");
    assert!(exists("option[value=cdp_attach][disabled]"));
    assert!(visible().contains("Camoufox/Firefox is parser_only; cdp_attach is Chromium-only"));
    input("#parity-extract_mode", "isolated_http");
    input("#parity-extract_url", "https://example.org/article");
    click("[data-action=scrapling-extract]").await;
    assert!(h.engine.borrow().calls.iter().any(|call| {
        call.body["url"] == "https://example.org/article"
            && call.body["mode"] == "isolated_http"
            && call.body.get("profile_id").is_none()
            && call.body.get("page_ref").is_none()
    }));
}

#[wasm_bindgen_test]
async fn engines_load_provider_and_submit_bounded_scrapling_actions() {
    let mut e = Engine::default();
    e.profiles[0]["status"] = json!("running");
    let h = mount(e, false).await;
    click("[data-action=nav][data-id=engines]").await;
    until(|| visible().contains("Fixture ready") && visible().contains("Fixture binary missing"))
        .await;
    click("[data-action=scrapling-check]").await;
    click("[data-action=scrapling-apply]").await;
    click("[data-action=confirm]").await;
    click("[data-action=scrapling-auto]").await;
    until(|| visible().contains("Automatic updates: on")).await;
    input("#parity-extract_profile", "alpha");
    input("#parity-extract_origin", "https://example.org/account");
    input("#parity-extract_selector", "main");
    click("[data-action=scrapling-extract]").await;
    assert!(
        !h.engine
            .borrow()
            .calls
            .iter()
            .any(|c| c.path.ends_with("/extract"))
    );
    input("#parity-extract_origin", "https://example.org");
    click("[data-action=scrapling-extract]").await;
    until(|| visible().contains("Extraction preview")).await;
    assert!(visible().contains("<strong>Fixture extracted text</strong>"));
    assert!(!exists(".ps-parity pre strong"));
    let calls = &h.engine.borrow().calls;
    for action in ["check", "apply", "config"] {
        assert!(
            calls
                .iter()
                .any(|c| c.path.ends_with(&format!("/updates/{action}")))
        );
    }
    let extraction = calls.iter().find(|c| c.path.ends_with("/extract")).unwrap();
    let job_id = extraction.body["job_id"].as_str().unwrap();
    assert!(
        !job_id.is_empty()
            && job_id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
    );
    assert_eq!(
        extraction.body,
        json!({"schema_version":1,"job_id":job_id,"profile_id":"alpha","origin":"https://example.org","selectors":["main"],"mode":"owned_html","extract_links":false,"adaptive":false})
    );
}

#[wasm_bindgen_test]
async fn extraction_cancel_waits_for_settlement_and_preserves_unrelated_running_profiles() {
    let mut e = Engine::default();
    for profile in &mut e.profiles {
        profile["status"] = json!("running");
    }
    let h = mount(e, false).await;
    click("[data-action=nav][data-id=engines]").await;
    until(|| visible().contains("Fixture ready")).await;
    input("#parity-extract_profile", "alpha");
    input("#parity-extract_origin", "https://example.org");
    input("#parity-extract_selector", "main");
    h.engine.borrow_mut().hold = "/api/integrations/scrapling/extract".into();
    click("[data-action=scrapling-extract]").await;
    until(|| !h.engine.borrow().pending.is_empty()).await;
    let job_id = h
        .engine
        .borrow()
        .calls
        .iter()
        .find(|call| call.path.ends_with("/extract"))
        .unwrap()
        .body["job_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(snapshot().busy);
    assert!(exists(
        "[data-action=scrapling-extract-cancel]:not([disabled])"
    ));
    click("[data-action=scrapling-extract-cancel]").await;
    until(|| visible().contains("Cancellation requested; waiting for extraction settlement."))
        .await;
    assert!(snapshot().busy);
    assert_eq!(h.engine.borrow().pending.len(), 1);
    assert!(snapshot().scrapling_preview.as_ref().unwrap().is_null());
    assert!(
        h.engine
            .borrow()
            .calls
            .iter()
            .any(|call| call.method == "POST"
                && call.path == format!("/api/integrations/scrapling/extractions/{job_id}/cancel"))
    );
    assert!(
        !h.engine
            .borrow()
            .calls
            .iter()
            .any(|call| call.method == "POST"
                && (call.path.ends_with("/close") || call.path.ends_with("/stop")))
    );
    assert!(
        h.engine
            .borrow()
            .profiles
            .iter()
            .all(|profile| profile["status"] == "running")
    );

    let (resolve, response) = {
        let mut engine = h.engine.borrow_mut();
        let call = engine
            .calls
            .iter()
            .find(|call| call.path.ends_with("/extract"))
            .unwrap()
            .clone();
        (engine.pending.remove(0), engine.answer(&call))
    };
    resolve.call1(&JsValue::NULL, &response).unwrap();
    until(|| !snapshot().busy && visible().contains("cancelled")).await;
    assert!(!exists("[data-action=scrapling-extract-cancel]"));
    assert_eq!(
        snapshot().scrapling_preview.as_ref().unwrap()["status"],
        "cancelled"
    );
    assert!(
        h.engine
            .borrow()
            .profiles
            .iter()
            .all(|profile| profile["status"] == "running")
    );
}

#[wasm_bindgen_test]
async fn saved_workflow_runs_in_background_and_can_be_cancelled_from_persisted_history() {
    let h = mount(Engine::default(), false).await;
    click("[data-action=nav][data-id=workflows]").await;
    until(|| visible().contains("No workflows saved.")).await;
    input("#parity-workflow_name", "Sample extraction");
    input("#parity-workflow_profile", "alpha");
    input("#parity-workflow_origin", "https://example.org");
    input("#parity-workflow_selector", "main");
    click("[data-action=workflow-retain]").await;
    click("[data-action=workflow-save]").await;
    until(|| visible().contains("Sample extraction")).await;
    click("[data-action=workflow-run]").await;
    until(|| visible().contains("Queued")).await;
    click("[data-action=workflow-cancel][data-id=fixture-run]").await;
    until(|| visible().contains("Cancelled")).await;
    let e = h.engine.borrow();
    assert!(
        e.calls.iter().any(|c| c.method == "POST"
            && c.path.ends_with("/run")
            && c.body["background"] == true)
    );
    assert!(
        e.calls
            .iter()
            .any(|c| c.path.ends_with("/fixture-run/cancel"))
    );
    assert!(!exists("[data-action=workflow-cancel]"));
}

#[wasm_bindgen_test]
async fn scrapling_install_progress_refreshes_before_the_apply_response_finishes() {
    let h = mount(Engine::default(), false).await;
    click("[data-action=nav][data-id=engines]").await;
    until(|| visible().contains("Fixture ready")).await;
    h.engine.borrow_mut().hold = "/api/integrations/scrapling/updates/apply".into();
    click("[data-action=scrapling-apply]").await;
    click("[data-action=confirm]").await;
    until(|| !h.engine.borrow().pending.is_empty()).await;
    h.engine.borrow_mut().parity.scrapling["progress"] = json!("installing");
    runtime().borrow_mut().last_poll = 0.0;

    until(|| visible().contains("installing")).await;
    assert!(snapshot().busy);
    assert_eq!(h.engine.borrow().pending.len(), 1);
    assert_eq!(
        snapshot().scrapling.as_ref().unwrap()["active_version"],
        "1.0"
    );

    let (resolve, response) = {
        let mut engine = h.engine.borrow_mut();
        let call = engine
            .calls
            .iter()
            .find(|call| call.path == "/api/integrations/scrapling/updates/apply")
            .unwrap()
            .clone();
        (engine.pending.remove(0), engine.answer(&call))
    };
    resolve.call1(&JsValue::NULL, &response).unwrap();
    until(|| !snapshot().busy && visible().contains("current")).await;
    assert_eq!(
        snapshot().scrapling.as_ref().unwrap()["active_version"],
        "2.0"
    );
}

#[wasm_bindgen_test]
async fn workflow_retention_binds_the_selected_page_and_exports_bounded_results() {
    let mut engine = Engine::default();
    engine.profiles[0]["status"] = json!("running");
    let h = mount(engine, false).await;
    click("[data-action=nav][data-id=workflows]").await;
    until(|| visible().contains("No workflows saved.")).await;
    input("#parity-workflow_name", "Retained extraction");
    input("#parity-workflow_profile", "alpha");
    input("#parity-workflow_origin", "https://example.org");
    input("#parity-workflow_selector", "main");
    click("[data-action=workflow-save]").await;
    assert!(
        !h.engine
            .borrow()
            .calls
            .iter()
            .any(|call| { call.method == "POST" && call.path == "/api/workflows" })
    );
    assert!(visible().contains("Retain extracted results"));
    click("[data-action=workflow-retain]").await;
    click("[data-action=workflow-save]").await;
    until(|| visible().contains("Retained extraction")).await;
    assert!(h.engine.borrow().calls.iter().any(|call| {
        call.method == "POST"
            && call.path == "/api/workflows"
            && call.body["retain_results"] == true
    }));

    click("[data-action=parity-pages][data-id=alpha]").await;
    assert!(visible().contains("Fixture page"));
    input("select[data-field^=run_page_]", "pg_fixture_a");
    click("[data-action=workflow-run]").await;
    assert!(h.engine.borrow().calls.iter().any(|call| {
        call.path.ends_with("/run") && call.body["page_bindings"] == json!({"alpha":"pg_fixture_a"})
    }));

    let artifacts = json!([{"profile_id":"alpha","result":{
        "page_ref":"pg_fixture_a","runtime_version":"0.5.2","runtime_generation":"fixture-gen",
        "rows":[["<b>Selected text</b>"]],"warnings":[],"truncated":false
    }}]);
    {
        let mut engine = h.engine.borrow_mut();
        engine.parity.retained = json!({"run_id":"retained-run","workflow_id":"extract-fixture","workflow_revision":2,"artifacts":artifacts,"steps":[{"failure_code":"page_closed"}]});
        engine.parity.runs = vec![
            json!({"run_id":"retained-run","workflow_id":"extract-fixture","result_ref":"retained-run","status":"completed","outcome":"partial"}),
        ];
    }
    click("[data-action=workflow-refresh]").await;
    click("[data-action=workflow-results][data-id=retained-run]").await;
    assert!(visible().contains("<b>Selected text</b>") && visible().contains("page_closed"));
    assert!(visible().contains("fixture-gen") && !exists(".ps-workflow-artifacts b"));
    let count = h.blobs.borrow().len();
    click("[data-action=workflow-export-json][data-id=retained-run]").await;
    click("[data-action=workflow-export-csv][data-id=retained-run]").await;
    assert_eq!(h.blobs.borrow().len(), count + 2);
    for (index, mime, expected) in [
        (count, "application/json", artifacts.to_string()),
        (
            count + 1,
            "text/csv",
            "profile_id,step_index,rows\r\n\"alpha\",0,\"[[\"\"<b>Selected text</b>\"\"]]\"\r\n"
                .into(),
        ),
    ] {
        let blob = h.blobs.borrow()[index].clone();
        assert_eq!(blob.type_(), mime);
        assert_eq!(
            JsFuture::from(blob.text())
                .await
                .unwrap()
                .as_string()
                .unwrap(),
            expected
        );
    }
    assert!(visible().contains("Workflow results downloaded."));
    h.engine.borrow_mut().parity.expired = true;
    click("[data-action=workflow-export-json][data-id=retained-run]").await;
    assert!(visible().contains("The retained result expired."));
    assert_eq!(h.blobs.borrow().len(), count + 2);
    assert!(!exists("[data-action=workflow-export-json]"));
}
