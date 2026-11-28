use super::*;

pub(super) struct Fixture {
    definitions: Vec<Value>,
    runs: Vec<Value>,
    scrapling: Value,
}

impl Default for Fixture {
    fn default() -> Self {
        Self {
            definitions: vec![],
            runs: vec![],
            scrapling: json!({"installed_version":"1.0","active_version":"1.0","latest_upstream_version":"2.0","known_good_version":"1.0","auto_update":false,"compatibility_reason":"Fixture ready"}),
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
                self.scrapling["active_version"] = json!("2.0");
                json!({"ok":true})
            }
            ("PUT", "/api/integrations/scrapling/updates/config") => {
                self.scrapling["auto_update"] = body["auto_update"].clone();
                self.scrapling.clone()
            }
            ("POST", "/api/integrations/scrapling/extract") => {
                json!({"schema_version":1,"status":"succeeded","rows":[["<strong>Fixture extracted text</strong>"]],"warnings":[],"truncated":false,"runtime_version":"2.0"})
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
    assert!(calls.iter().any(|c| c.path.ends_with("/extract") && c.body == json!({"schema_version":1,"profile_id":"alpha","origin":"https://example.org","selector":"main","mode":"page_snapshot"})));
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
