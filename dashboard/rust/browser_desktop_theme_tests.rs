use super::*;

#[wasm_bindgen_test]
async fn desktop_theme_syncs_on_startup_and_toggle() {
    let h = mount(Engine::default(), true).await;
    until(|| h.engine.borrow().calls.iter().any(|c| c.path == "/theme")).await;
    click("[data-action=theme]").await;
    until(|| {
        h.engine
            .borrow()
            .calls
            .iter()
            .any(|c| c.path == "/theme" && c.body["theme"] == "light")
    })
    .await;
    let engine = h.engine.borrow();
    let sent: Vec<_> = engine.calls.iter().filter(|c| c.path == "/theme").collect();
    assert_eq!(
        sent.iter().map(|c| s(&c.body, "theme")).collect::<Vec<_>>(),
        ["dark", "light"]
    );
    assert!(
        sent.iter().all(|c| c.method == "POST"
            && c.theme_token == "a".repeat(64)
            && c.redirect == "error")
    );
}

#[wasm_bindgen_test]
async fn late_desktop_bridge_gets_the_latest_theme() {
    let h = mount(Engine::default(), false).await;
    click("[data-action=theme]").await;
    assert!(!h.engine.borrow().calls.iter().any(|c| c.path == "/theme"));
    let config = json!({"endpoint":"http://127.0.0.1:17932","token":"a".repeat(64)});
    Reflect::set(
        window().as_ref(),
        &JsValue::from_str("__NUMERA_UPDATES__"),
        &js_sys::JSON::parse(&config.to_string()).unwrap(),
    )
    .unwrap();
    window()
        .dispatch_event(&Event::new("numera-updates-ready").unwrap())
        .unwrap();
    until(|| {
        h.engine
            .borrow()
            .calls
            .iter()
            .any(|c| c.path == "/theme" && c.body["theme"] == "light")
    })
    .await;
}
