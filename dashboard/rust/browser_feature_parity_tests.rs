use super::*;

pub(super) struct Fixture {
    definitions: Vec<Value>,
    runs: Vec<Value>,
    scrapling: Value,
    cancelled_extraction: Option<String>,
}

impl Default for Fixture {
    fn default() -> Self {
        Self {
            definitions: vec![],
            runs: vec![],
            cancelled_extraction: None,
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
            ("GET", "/api/integrations/scrapling/status") => self.scrapling.clone(),
            ("POST", "/api/integrations/scrapling/updates/check") => json!({"ok":true}),
            ("POST", "/api/integrations/scrapling/updates/apply") => {
                self.scrapling["installed_version"] = json!("2.0");
                self.scrapling["active_version"] = json!("2.0");
                self.scrapling["progress"] = json!("current");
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
        json!({"schema_version":1,"job_id":job_id,"profile_id":"alpha","origin":"https://example.org","selector":"main","mode":"page_snapshot"})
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
async fn workflow_retention_requires_explicit_choice_and_exports_selected_json_results() {
    let h = mount(Engine::default(), false).await;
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
    assert!(visible().contains("Retain extracted results in run history"));
    click("[data-action=workflow-retain]").await;
    click("[data-action=workflow-save]").await;
    until(|| visible().contains("Retained extraction")).await;
    assert!(h.engine.borrow().calls.iter().any(|call| {
        call.method == "POST"
            && call.path == "/api/workflows"
            && call.body["retain_results"] == true
    }));

    let artifacts = json!([{
        "profile_id":"alpha","step":1,"origin":"https://example.org",
        "selector":"main","result":{
            "schema_version":1,"job_id":"fixture-job","status":"succeeded",
            "rows":[["<b>Selected text</b>"]],"warnings":[],"truncated":false,
            "runtime_version":"0.5.1"
        }
    }]);
    h.engine.borrow_mut().parity.runs = vec![json!({
        "run_id":"retained-run","workflow_id":"extract-fixture","retain_results":true,
        "status":"completed","outcome":"succeeded","per_profile_results":[],
        "artifacts":artifacts
    })];
    click("[data-action=workflow-refresh]").await;
    until(|| visible().contains("<b>Selected text</b>")).await;
    assert!(!exists(".ps-workflow-artifacts b"));
    let count = h.blobs.borrow().len();
    click("[data-action=workflow-export][data-id=retained-run]").await;
    until(|| h.blobs.borrow().len() == count + 1).await;
    let blob = h.blobs.borrow()[count].clone();
    assert_eq!(blob.type_(), "application/json");
    let encoded = JsFuture::from(blob.text())
        .await
        .unwrap()
        .as_string()
        .unwrap();
    let exported: Value = serde_json::from_str(&encoded).unwrap();
    assert_eq!(exported, artifacts);
}
