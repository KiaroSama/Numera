use numera_dashboard::{
    model::{App, Editor, ScraplingExtraction, new_profile},
    render,
};
use serde_json::json;

#[test]
fn help_renders_navigation_documentation_and_every_readme_wallet() {
    let app = App {
        view: "help".into(),
        config: json!({"version": "0.39.0"}),
        ..App::default()
    };
    assert!(render::app(&app).contains(r#"data-action="nav" data-id="help""#));
    assert!(
        app.commands().iter().any(|(label, action, id)| {
            label == "Go to Help" && action == "nav" && id == "help"
        })
    );
    let html = render::view(&app);
    assert!(html.contains("Help &amp; Documentation") && html.contains("v0.39.0"));
    assert!(html.contains("Thank you for using Numera Browser. If this project saves you time or helps your work, optional donations help support ongoing maintenance and signed releases."));
    for suffix in ["", "#readme", "/releases", "/issues"] {
        assert!(html.contains(&format!(
            r#"href="https://github.com/KiaroSama/Numera-Browser{suffix}""#
        )));
    }
    let donate = include_str!("../../README.md")
        .split_once("## Donate")
        .expect("README donation section")
        .1;
    let mut wallets = 0;
    for row in donate.lines().filter(|line| line.contains('`')) {
        let mut cells = row.split('|').skip(1).map(str::trim);
        let currency = cells.next().expect("Wallet currency");
        let network = cells.next().expect("Wallet network");
        let address = cells.next().expect("Wallet address").trim_matches('`');
        let expected = format!(
            r#"data-action="copy-text" data-id="{address}" aria-label="Copy {currency} address on {network}""#
        );
        assert!(
            html.contains(&expected),
            "Missing Copy button for {currency} on {network}"
        );
        assert!(html.contains(&format!("<code>{address}</code>")));
        wallets += 1;
    }
    assert_eq!(wallets, 8);
    assert_eq!(html.matches(r#"data-action="copy-text""#).count(), wallets);
}

#[test]
fn extraction_cancel_remains_usable_while_busy_and_acknowledgment_is_not_settlement() {
    let mut app = App {
        mode: "live".into(),
        view: "engines".into(),
        busy: true,
        scrapling: Err("Status refresh is temporarily unavailable".into()),
        scrapling_extraction: Some(ScraplingExtraction {
            job_id: "extract-fixture".into(),
            cancel_pending: false,
            cancel_requested: false,
        }),
        ..App::default()
    };
    let html = render::view(&app);
    let cancel = html
        .split("data-action=\"scrapling-extract-cancel\"")
        .nth(1)
        .expect("A pending extraction must expose its cancellation action")
        .split('>')
        .next()
        .expect("Cancellation button has an opening tag");
    assert!(!cancel.contains("disabled"));
    assert!(cancel.contains("data-id=\"extract-fixture\""));

    app.scrapling_extraction
        .as_mut()
        .expect("pending extraction")
        .cancel_requested = true;
    let requested = render::view(&app);
    assert!(requested.contains("Cancellation requested; waiting for extraction settlement."));
    assert!(!requested.contains("Extraction cancelled"));
    assert!(
        app.scrapling_preview
            .as_ref()
            .expect("no settled result")
            .is_null()
    );

    app.scrapling_extraction = None;
    app.busy = false;
    assert!(!render::view(&app).contains("data-action=\"scrapling-extract-cancel\""));
}

#[test]
fn camoufox_migration_reason_and_unforwarded_settings_are_explicit() {
    let app = App {
        mode: "live".into(),
        ..App::default()
    };
    let mut profile = new_profile("", "camoufox");
    profile["_new"] = json!(false);
    profile["id"] = json!("identity-fixture");
    let mut editor = Editor::new(profile);
    editor.tab = "fingerprint".into();
    editor.identity = Some(Ok(json!({
        "schema_version":1,"generator_version":"legacy-generator",
        "migration_status":"requires_migration",
        "migration_reason":"Regenerate the unsupported <generation> before launching",
        "seed":"private-seed","salt":"private-salt"
    })));
    let html = render::editor_view(&app, &editor);
    assert!(html.contains("Identity migration required"));
    assert!(html.contains("Regenerate the unsupported &lt;generation&gt; before launching"));
    assert!(html.contains("persisted seed"));
    assert!(!html.contains("private-seed") && !html.contains("private-salt"));
    for label in ["Timezone", "Geolocation", "Do Not Track"] {
        let row = html
            .split(&format!("<dt>{label}</dt>"))
            .nth(1)
            .expect("Summary setting row exists")
            .split("</dd>")
            .next()
            .expect("Summary setting value exists");
        assert!(
            row.contains("not applied by Camoufox"),
            "Unqualified stored {label}"
        );
    }

    let mut chromium = Editor::new(new_profile("", "playwright"));
    chromium.tab = "fingerprint".into();
    let html = render::editor_view(&app, &chromium);
    assert!(!html.contains("not applied by Camoufox"));
}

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

#[test]
fn incompatible_scrapling_release_remains_visible_with_installation_disabled() {
    let app = App {
        mode: "live".into(),
        view: "engines".into(),
        scrapling: Ok(json!({
            "schema_version":1,"enabled":true,"available":true,
            "installed_version":"0.5.1","active_version":"0.5.1",
            "latest_upstream_version":"0.6.0","known_good_version":"0.5.1",
            "auto_update":false,"blocked_candidates":[],"progress":"incompatible",
            "compatibility_reason":"This release requires a newer adapter",
            "last_checked_utc":"2026-12-01T00:00:00Z"
        })),
        ..App::default()
    };
    let html = render::view(&app);
    assert!(html.contains("0.6.0"));
    assert!(html.contains("This release requires a newer adapter"));
    let update_button = html
        .split("data-action=\"scrapling-apply\"")
        .nth(1)
        .expect("the manual update control must remain visible")
        .split('>')
        .next()
        .expect("the update button must have an opening tag");
    assert!(update_button.contains("disabled"));
    let check_button = html
        .split("data-action=\"scrapling-check\"")
        .nth(1)
        .expect("the manual check control must remain visible")
        .split('>')
        .next()
        .expect("the check button must have an opening tag");
    assert!(!check_button.contains("disabled"));
}

#[test]
fn missing_scrapling_runtime_offers_explicit_repair_after_bootstrap_failures() {
    for progress in ["failed", "blocked", "interrupted", "unavailable"] {
        let app = App {
            mode: "live".into(),
            view: "engines".into(),
            scrapling: Ok(json!({
                "schema_version":1,"enabled":true,"available":false,
                "health":"missing","installed_version":null,"active_version":null,
                "latest_upstream_version":"0.5.2","known_good_version":null,
                "auto_update":false,"blocked_candidates":["0.5.2"],"progress":progress,
                "compatibility_reason":"Could not verify upstream Scrapling metadata",
                "prerequisite_failure":"Install a supported Python interpreter and retry"
            })),
            ..App::default()
        };
        let html = render::view(&app);
        let repair = html
            .split("data-action=\"scrapling-apply\"")
            .nth(1)
            .expect("Runtime recovery action")
            .split("</button>")
            .next()
            .expect("Runtime recovery button");
        assert!(
            !repair.contains("disabled"),
            "Recovery blocked for {progress}"
        );
        assert!(repair.contains("Repair runtime"));
        assert!(html.contains("Install a supported Python interpreter and retry"));
    }
}

#[test]
fn scrapling_repair_cannot_overlap_installation_or_enable_a_disabled_integration() {
    for health in ["missing", "broken"] {
        for (enabled, progress) in [(true, "installing"), (false, "failed")] {
            let app = App {
                mode: "live".into(),
                view: "engines".into(),
                scrapling: Ok(json!({
                    "enabled":enabled,"available":false,"health":health,
                    "active_version":null,"progress":progress,"auto_update":false
                })),
                ..App::default()
            };
            let html = render::view(&app);
            let repair = html
                .split("data-action=\"scrapling-apply\"")
                .nth(1)
                .expect("Runtime recovery action")
                .split('>')
                .next()
                .expect("Runtime recovery button");
            assert!(
                repair.contains("disabled"),
                "Recovery admitted for {health}/{progress}"
            );
        }
    }
}

#[test]
fn scrapling_renders_selected_pages_and_limits_cdp_to_chromium_engines() {
    let mut app = App {
        mode: "live".into(),
        view: "engines".into(),
        parity_form: json!({"extract_profile":"p","extract_mode":"cdp_attach"}),
        scrapling: Ok(
            json!({"enabled":true,"health":"healthy","active_version":"0.5.2","capabilities":{"cdp_attach_runtime_ready":true}}),
        ),
        ..App::default()
    };
    app.owned_pages.insert(
        "p".into(),
        Ok(vec![
            json!({"page_ref":"pg_a","origin":"https://example.org","title":"<Secret>"}),
        ]),
    );
    for engine in ["playwright", "patchright", "cloak", "camoufox"] {
        app.profiles =
            vec![json!({"id":"p","name":"Test profile","engine":engine,"status":"running"})];
        let html = render::view(&app);
        assert!(html.contains("Auto (only when one eligible page matches)"));
        assert!(
            html.contains("https://example.org · &lt;Secret&gt;") && html.contains("Refresh pages")
        );
        let firefox = engine == "camoufox";
        assert_eq!(
            html.contains("<option disabled value=\"cdp_attach\""),
            firefox
        );
        assert_eq!(
            html.contains("Camoufox/Firefox is parser_only; cdp_attach is Chromium-only"),
            firefox
        );
    }
    app.scrapling.as_mut().expect("Fixture runtime status")["health"] = json!("broken");
    assert!(render::view(&app).contains("Repair runtime"));
}

#[test]
fn workflow_partial_history_exposes_bounded_escaped_profile_and_step_results() {
    let app = App {
        mode: "live".into(),
        view: "workflows".into(),
        workflow_defs: Ok(json!([])),
        workflow_runs: Ok(json!([{
            "run_id":"run-fixture","workflow_id":"extract-fixture",
            "status":"completed","outcome":"partial","cancelled":false,
            "per_profile_results":[
                {"profile_id":"alpha<&>","outcome":"succeeded","steps":[
                    {"step":1,"outcome":"succeeded","status":"succeeded","matches":3,"truncated":true}
                ]},
                {"profile_id":"bravo","outcome":"failed","steps":[
                    {"step":1,"outcome":"failed","status":"invalid_selector","matches":0,"truncated":false}
                ]}
            ],"artifacts":[]
        }])),
        ..App::default()
    };
    let html = render::view(&app);
    assert!(html.contains("alpha&lt;&amp;&gt;"));
    assert!(!html.contains("alpha<&>"));
    assert!(html.contains("bravo"));
    assert!(html.contains("Step 1"));
    assert!(html.contains("3 matches"));
    assert!(html.contains("Truncated"));
    assert!(html.contains("Invalid selector"));
    assert!(!html.contains("data-action=\"workflow-cancel\""));
}

#[test]
fn workflow_retained_results_are_escaped_and_export_is_withheld_when_oversized() {
    let mut app = App {
        mode: "live".into(),
        view: "workflows".into(),
        workflow_defs: Ok(json!([])),
        workflow_runs: Ok(json!([{
            "run_id":"run-fixture","workflow_id":"extract-fixture",
            "status":"completed","outcome":"succeeded","retain_results":true,
            "result_ref":"run-fixture"
        }])),
        ..App::default()
    };
    let codes = [
        "session_missing",
        "origin_denied",
        "runtime_invalid",
        "timeout",
        "profile_busy",
        "page_closed",
        "page_ambiguous",
        "cdp_unsupported",
    ];
    app.workflow_results.insert("run-fixture".into(), Ok(json!({
        "workflow_revision":2,
        "steps": codes.map(|code| json!({"failure_code":code})),
        "artifacts":[{"result":{"rows":[["<script>selected text</script>"]],"page_ref":"pg_fixture","runtime_version":"0.5.2","runtime_generation":"fixture-gen"}}]
    })));
    let html = render::view(&app);
    assert!(html.contains("&lt;script&gt;selected text&lt;/script&gt;"));
    assert!(!html.contains("<script>selected text</script>"));
    assert!(
        html.contains("data-action=\"workflow-export-json\"")
            && html.contains("data-action=\"workflow-export-csv\"")
    );
    for marker in
        codes
            .into_iter()
            .chain(["Workflow revision", "pg_fixture", "fixture-gen", "0.5.2"])
    {
        assert!(html.contains(marker), "Missing {marker}");
    }
    let artifacts = &mut app
        .workflow_results
        .get_mut("run-fixture")
        .expect("Fixture run")
        .as_mut()
        .expect("Fixture retained results")["artifacts"];
    artifacts[0]["result"]["rows"] = json!([["x".repeat(65_536)]]);
    let html = render::view(&app);
    assert!(!html.contains("data-action=\"workflow-export-json\""));
    assert!(html.contains("Results exceed the supported preview and export limit"));
}
