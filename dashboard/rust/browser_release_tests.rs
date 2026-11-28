use super::*;

#[wasm_bindgen_test]
async fn cookie_exports_download_both_formats_without_following_redirects() {
    let h = mount(Engine::default(), false).await;
    open().await;
    click("[data-action=tab][data-id=advanced]").await;
    for (format, mime, content) in [
        ("json", "application/json", r#"{"cookies":[]}"#),
        ("netscape", "text/plain", "# Netscape HTTP Cookie File\n"),
    ] {
        let seen = h.blobs.borrow().len();
        click(&format!("[data-action=export-cookies][data-id={format}]")).await;
        until(|| h.blobs.borrow().len() == seen + 1).await;
        let blob = h.blobs.borrow()[seen].clone();
        assert_eq!(blob.type_(), mime);
        assert_eq!(
            JsFuture::from(blob.text())
                .await
                .unwrap()
                .as_string()
                .as_deref(),
            Some(content)
        );
        let path = format!("/api/profiles/alpha/cookies/export?format={format}");
        assert!(
            h.engine
                .borrow()
                .calls
                .iter()
                .any(|c| c.path == path && c.method == "GET" && c.redirect == "error")
        );
    }
}

#[wasm_bindgen_test]
async fn readiness_and_stop_are_scoped_to_the_clicked_or_selected_profile() {
    let mut engine = Engine::default();
    for p in &mut engine.profiles {
        p["status"] = json!("running");
    }
    let h = mount(engine, false).await;
    click("[data-action=profile-ip-check][data-id=alpha]").await;
    until(|| visible().contains("IP check: ready")).await;
    assert!(visible().contains("192.0.2.1"));
    assert_eq!(
        document()
            .query_selector_all(".ps-readiness")
            .unwrap()
            .length(),
        1
    );
    click("[data-action=select][data-id=alpha]").await;
    click("[data-action=fleet-stop]").await;
    until(|| {
        snapshot()
            .profiles
            .iter()
            .any(|p| p["id"] == "alpha" && p["status"] == "stopped")
    })
    .await;
    let engine = h.engine.borrow();
    assert_eq!(engine.profiles[1]["status"], "running");
    assert!(engine.calls.iter().any(|c| c.path == "/api/fleet/sync"
        && c.body == json!({"profile_ids":["alpha"],"url":null,"action":"stop"})));
}

fn running_fleet(total: usize) -> Engine {
    let mut engine = Engine::default();
    engine.profiles = (0..=total)
        .map(|i| {
            let mut profile = engine.profiles[0].clone();
            profile["id"] = json!(format!("fleet-{i:02}"));
            profile["status"] = json!("running");
            profile
        })
        .collect();
    engine
}

#[wasm_bindgen_test]
async fn five_selected_windows_stop_in_batches_of_four_and_one() {
    let h = mount(running_fleet(5), false).await;
    change(|a| a.selected = (0..5).map(|i| format!("fleet-{i:02}")).collect());
    draw();
    click("[data-action=fleet-stop]").await;
    until(|| visible().contains("Stopped 5 of 5")).await;
    let e = h.engine.borrow();
    assert_eq!(
        e.calls
            .iter()
            .filter(|c| c.path == "/api/fleet/sync")
            .map(|c| strings(&c.body["profile_ids"]).len())
            .collect::<Vec<_>>(),
        [4, 1]
    );
    assert_eq!(e.profiles[5]["status"], "running");
}

#[wasm_bindgen_test]
async fn nine_selected_windows_preserve_batch_two_failure_and_continue() {
    let mut e = running_fleet(9);
    e.fleet_refused = "fleet-05".into();
    let h = mount(e, false).await;
    change(|a| a.selected = (0..9).map(|i| format!("fleet-{i:02}")).collect());
    draw();
    click("[data-action=fleet-stop]").await;
    until(|| visible().contains("Stopped 8 of 9")).await;
    let e = h.engine.borrow();
    assert_eq!(
        e.calls
            .iter()
            .filter(|c| c.path == "/api/fleet/sync")
            .map(|c| strings(&c.body["profile_ids"]).len())
            .collect::<Vec<_>>(),
        [4, 4, 1]
    );
    assert_eq!(snapshot().selected, BTreeSet::from(["fleet-05".into()]));
    assert!(visible().contains("Fixture stop refusal"));
    assert_eq!(e.profiles[5]["status"], "running");
    assert_eq!(e.profiles[9]["status"], "running");
}

#[wasm_bindgen_test]
async fn cancellation_waits_for_the_in_flight_batch_and_leaves_the_rest_selected() {
    let h = mount(running_fleet(9), false).await;
    h.engine.borrow_mut().hold = "/api/fleet/sync".into();
    change(|a| a.selected = (0..9).map(|i| format!("fleet-{i:02}")).collect());
    draw();
    click("[data-action=fleet-stop]").await;
    until(|| !h.engine.borrow().pending.is_empty()).await;
    click("[data-action=fleet-stop-cancel]").await;
    let (resolve, answer) = {
        let mut engine = h.engine.borrow_mut();
        let call = engine
            .calls
            .iter()
            .find(|c| c.path == "/api/fleet/sync")
            .unwrap()
            .clone();
        (engine.pending.remove(0), engine.answer(&call))
    };
    resolve.call1(&JsValue::NULL, &answer).unwrap();
    until(|| visible().contains("5 not attempted")).await;
    assert_eq!(
        h.engine
            .borrow()
            .calls
            .iter()
            .filter(|c| c.path == "/api/fleet/sync")
            .count(),
        1
    );
    assert_eq!(snapshot().selected.len(), 5);
    assert_eq!(h.engine.borrow().profiles[9]["status"], "running");
}

#[wasm_bindgen_test]
async fn release_mutations_send_the_shell_approval_and_apply_requires_review() {
    let h = mount(Engine::default(), true).await;
    change(|a| {
        a.mcp_bridge_command = Some("numera-engine mcp --bridge http://127.0.0.1:17654".into())
    });
    click("[data-action=nav][data-id=settings]").await;
    until(|| snapshot().release_preferences.is_object()).await;
    click("[data-action=release-preference][data-id=app_auto_update]").await;
    until(|| snapshot().release_preferences["app_auto_update"] == true).await;
    click("[data-action=release-check][data-id=browsers]").await;
    until(|| visible().contains("Camoufox: 1 installed")).await;
    click("[data-action=release-check][data-id=app]").await;
    until(|| exists("[data-action=release-apply][data-id=app]")).await;
    click("[data-action=release-apply][data-id=app]").await;
    until(|| exists("[data-action=confirm]")).await;
    assert!(
        !h.engine
            .borrow()
            .calls
            .iter()
            .any(|c| c.path == "/api/updates/apply")
    );
    click("[data-action=confirm]").await;
    until(|| visible().contains("Applied fixture update")).await;
    let engine = h.engine.borrow();
    let apply = engine
        .calls
        .iter()
        .find(|c| c.path == "/api/updates/apply")
        .expect("update apply call");
    assert_eq!(
        apply.body,
        json!({"channel":"app", "clean_old":true,"offerId":"1".repeat(64)})
    );
    assert_eq!(apply.update_approval, "a".repeat(64));
    assert_eq!(apply.redirect, "error");
    let saved = engine
        .calls
        .iter()
        .find(|c| c.path == "/api/updates/preferences" && c.method == "PUT")
        .expect("preferences write");
    assert_eq!(saved.update_approval, "a".repeat(64));
    assert_eq!(saved.redirect, "error");
    assert!(
        engine
            .calls
            .iter()
            .filter(|c| c.path != "/api/updates/apply"
                && (c.path != "/api/updates/preferences" || c.method != "PUT"))
            .all(|c| c.update_approval.is_empty())
    );
}

#[wasm_bindgen_test]
async fn combined_update_shows_both_versions_and_sends_approved_all_channel() {
    let h = mount(Engine::default(), true).await;
    h.engine.borrow_mut().preferences["clean_old_versions_on_update"] = json!(false);
    change(|a| {
        a.mcp_bridge_command = Some("numera-engine mcp --bridge http://127.0.0.1:17654".into());
    });
    click("[data-action=nav][data-id=settings]").await;
    until(|| snapshot().release_preferences.is_object()).await;
    click("[data-action=release-check][data-id=all]").await;
    until(|| visible().contains("App: 1.0.0 installed. 1.1.0 available.")).await;
    assert!(visible().contains("Chromium: 158 installed. 159 available."));
    click("[data-action=release-apply][data-id=all]").await;
    assert!(visible().contains("Apply the App + Browsers update?"));
    assert!(
        !h.engine
            .borrow()
            .calls
            .iter()
            .any(|call| call.path == "/api/updates/apply")
    );
    click("[data-action=confirm]").await;
    until(|| visible().contains("Applied fixture update")).await;
    let engine = h.engine.borrow();
    assert!(engine.calls.iter().any(|call| call.method == "GET"
        && call.path == "/api/updates/check?channel=all"
        && call.update_approval.is_empty()));
    let apply = engine
        .calls
        .iter()
        .find(|call| call.method == "POST" && call.path == "/api/updates/apply")
        .expect("combined update apply request");
    assert_eq!(
        apply.body,
        json!({"channel":"all","clean_old":false,"offerId":"1".repeat(64)})
    );
    assert_eq!(apply.update_approval, "a".repeat(64));
    assert_eq!(apply.redirect, "error");
}

#[wasm_bindgen_test]
async fn mcp_connection_check_sends_only_a_loopback_ping() {
    let h = mount(Engine::default(), false).await;
    set_auth("fixture-token");
    change(|a| {
        a.mcp_bridge_command = Some("numera-engine mcp --bridge http://127.0.0.1:17654".into())
    });
    click("[data-action=nav][data-id=settings]").await;
    assert!(visible().contains("numera-engine mcp --bridge http://127.0.0.1:17654"));
    assert!(!visible().contains("fixture-token"));
    click("[data-action=mcp-check]").await;
    until(|| visible().contains("MCP bridge responded")).await;
    assert!(h.engine.borrow().calls.iter().any(|c| c.path == "/api/mcp"
        && c.body == json!({"jsonrpc":"2.0","id":"dashboard-ping","method":"ping"})
        && c.bearer == "fixture-token"
        && c.redirect == "error"));
}

#[wasm_bindgen_test]
async fn channel_update_approval_cannot_authorize_a_replacement_offer() {
    let h = mount(Engine::default(), true).await;
    change(|a| {
        a.mcp_bridge_command = Some("numera-engine mcp --bridge http://127.0.0.1:17654".into());
    });
    click("[data-action=nav][data-id=settings]").await;
    until(|| snapshot().release_preferences.is_object()).await;
    click("[data-action=release-check][data-id=all]").await;
    click("[data-action=release-apply][data-id=all]").await;
    assert!(exists("[data-action=confirm]"));

    h.engine.borrow_mut().release_offer_id = "2".repeat(64);
    click("[data-action=confirm]").await;
    until(|| !snapshot().busy).await;
    assert!(visible().contains("reviewed update offer changed"));
    assert!(!visible().contains("Applied fixture update"));
    let engine = h.engine.borrow();
    let apply = engine
        .calls
        .iter()
        .find(|call| call.path == "/api/updates/apply")
        .unwrap();
    assert_eq!(apply.body["offerId"], "1".repeat(64));
    assert_ne!(apply.body["offerId"], engine.release_offer_id);
}
