use numera_dashboard::{
    model::{App, Editor, new_profile},
    render,
};
use serde_json::json;

#[test]
fn workflow_history_distinguishes_all_terminal_outcomes_with_icons() {
    let mut app = App {
        mode: "live".into(),
        view: "workflows".into(),
        ..App::default()
    };
    app.workflow_defs = Ok(json!([]));
    app.workflow_runs = Ok(
        json!([{"run_id":"a","outcome":"succeeded"},{"run_id":"b","outcome":"partial"},{"run_id":"c","outcome":"failed"},{"run_id":"d","outcome":"cancelled"},{"run_id":"e","outcome":"outcome_unknown"}]),
    );
    let html = render::view(&app);
    for name in [
        "Succeeded",
        "Partial",
        "Failed",
        "Cancelled",
        "Outcome unknown",
    ] {
        assert!(html.contains(name), "missing {name}");
    }
    assert_eq!(html.matches("class=\"ps-workflow-outcome\"").count(), 5);
    assert!(html.contains("<svg"));
    assert!(!html.contains("data-action=\"workflow-cancel\""));
}

#[test]
fn engines_show_module_versions_and_report_provider_unavailable_without_guessing() {
    let mut app = App {
        mode: "live".into(),
        view: "engines".into(),
        ..App::default()
    };
    assert!(render::view(&app).contains("Checking provider"));
    app.scrapling = Ok(
        json!({"installed_version":"1.0","active_version":"1.0","latest_upstream_version":"2.0","known_good_version":"0.9","auto_update":true,"compatibility_reason":"Fixture inspection"}),
    );
    for state in ["missing", "incompatible", "installed"] {
        app.core_v2 = Ok(
            json!({"status":state,"contract_major":2,"reason":"Fixture descriptor","installed_version":"2.0"}),
        );
        let html = render::view(&app);
        assert!(html.contains(&format!("data-provider-status=\"{state}\"")));
        assert!(html.contains("Fixture descriptor"));
        assert!(html.contains("Latest upstream"));
        assert!(html.contains("Known-good"));
        assert!(html.contains("Automatic updates: on"));
    }
}

#[test]
fn legacy_camoufox_profile_must_be_migrated_and_never_shows_identity_secret_metadata() {
    let app = App {
        mode: "live".into(),
        ..App::default()
    };
    let mut profile = new_profile("", "camoufox");
    profile["_new"] = json!(false);
    profile["id"] = json!("legacy");
    profile["name"] = json!("Legacy");
    profile["os"] = json!("Android");
    let mut editor = Editor::new(profile);
    editor.capabilities = Some(Ok(
        json!({"compatible":false,"migration_status":"requires_migration","requested_os":"android","effective_os":null,"fields":{}}),
    ));
    editor.identity = Some(Ok(
        json!({"profile_id":"legacy","generator_version":"fixture-1","seed":"private-seed","salt":"private-salt"}),
    ));
    let html = render::editor_view(&app, &editor);
    assert!(html.contains("Migration required"));
    assert!(html.contains("Camoufox does not support Android or mobile"));
    assert!(html.contains("Regenerate identity"));
    assert!(!html.contains("private-seed") && !html.contains("private-salt"));
}
