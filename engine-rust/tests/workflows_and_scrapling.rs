#![cfg(feature = "test-support")]

use numera_core::{
    browser::workflows::{ProductStore, ProductWorkflowDefinition, WorkflowOutcome},
    integrations::{
        scrapling_updates::{RuntimeEntry, ScraplingManifest, testing::*},
        worker_protocol::{ExtractRequest, MAX_HTML, parse_origin},
    },
    storage::archive_paths::Staging,
};
use serde_json::json;
use std::{fs, io};

#[test]
fn aggregate_outcome_and_exit_codes_follow_observed_results() {
    use WorkflowOutcome::*;
    for (outcomes, expected, exit) in [
        (vec![Succeeded, Succeeded], Succeeded, 0),
        (vec![Failed, Failed], Failed, 1),
        (vec![Succeeded, Failed], Partial, 3),
        (vec![Succeeded, OutcomeUnknown], OutcomeUnknown, 4),
        (vec![Succeeded, Cancelled], Cancelled, 130),
        (vec![Cancelled, OutcomeUnknown], OutcomeUnknown, 4),
    ] {
        let actual = WorkflowOutcome::aggregate(outcomes);
        assert_eq!(actual, expected);
        assert_eq!(actual.exit_code(), exit);
    }
    assert_eq!(
        WorkflowOutcome::io(&io::Error::from(io::ErrorKind::TimedOut)),
        OutcomeUnknown
    );
    assert_eq!(
        WorkflowOutcome::io(&io::Error::from(io::ErrorKind::UnexpectedEof)),
        OutcomeUnknown
    );
}

#[test]
fn definition_and_cancellation_survive_store_reload() -> io::Result<()> {
    let mut temp = Staging::new(&std::env::temp_dir(), "product-workflow-test-")?;
    let definition: ProductWorkflowDefinition = serde_json::from_value(
        json!({"id":"extract","name":"Extract","schema_version":1,"revision":1,"mode":"extract","profile_ids":["one"],"origins":["https://example.org"],"steps":[{"origin":"https://example.org","selector":"p::text"}]}),
    )?;
    ProductStore(temp.path()?).save(&definition)?;
    let reloaded = ProductStore(temp.path()?);
    assert_eq!(reloaded.load("extract")?.revision, 1);
    assert!(definition.profiles(&["two".into()]).is_err());
    let run = reloaded.begin(&definition, numera_core::native_entry::now()?)?;
    assert!(reloaded.cancel(&run.run_id)?.cancelled);
    assert!(ProductStore(temp.path()?).runs()?[0].cancelled);
    temp.cleanup()
}

#[test]
fn offline_metadata_leaves_active_generation_and_preferences_unchanged() -> io::Result<()> {
    let mut state = ScraplingManifest::default();
    set_generations(&mut state, "active", None);
    state.active_version = Some(VERSION.into());
    assert!(
        process_metadata(
            &mut state,
            Err(io::Error::from(io::ErrorKind::NotConnected))
        )?
        .is_none()
    );
    assert_eq!(state.progress, "unavailable");
    assert_eq!(active_generation(&state), Some("active"));
    assert_eq!(state.latest_upstream_version, None);
    assert!(!state.auto_update);
    Ok(())
}

#[test]
fn rollback_keeps_job_runtime_pinned_and_persists_blocked_candidate() -> io::Result<()> {
    let mut temporary = Staging::new(&std::env::temp_dir(), "scrapling-rollback-test-")?;
    let root = temporary.path()?;
    fs::create_dir_all(directory(root))?;
    let mut state = ScraplingManifest::default();
    set_generations(&mut state, "candidate", Some("previous"));
    state.installed_version = Some(VERSION.into());
    state.active_version = Some(VERSION.into());
    state.known_good_version = Some(VERSION.into());
    state.runtimes = ["candidate", "previous"]
        .map(|generation| RuntimeEntry {
            version: VERSION.into(),
            generation: generation.into(),
        })
        .into();
    save(root, &state)?;
    let pinned = runtime(root, &state, "candidate")?;
    rollback(root, &pinned)?;
    let state = read(root)?;
    assert_eq!(active_generation(&state), Some("previous"));
    assert_ne!(runtime(root, &state, "previous")?.python(), pinned.python());
    assert_eq!(state.blocked_candidates, [VERSION]);
    temporary.cleanup()
}

#[test]
fn candidate_rejects_unapproved_version_and_hash() {
    let metadata = json!({"info":{"version":VERSION,"name":"scrapling"},"urls":[{"filename":WHEEL,"yanked":false,"url":format!("https://files.pythonhosted.org/packages/{WHEEL}"),"digests":{"sha256":SHA256}}]});
    assert!(candidate(&metadata).is_ok());
    let mut bad = metadata;
    bad["urls"][0]["digests"]["sha256"] = "wrong".into();
    assert!(candidate(&bad).is_err());
    bad["info"]["version"] = "9.0".into();
    assert!(candidate(&bad).is_err());
}

#[test]
fn explicit_origin_and_parser_bounds_are_required() -> Result<(), Box<dyn std::error::Error>> {
    for origin in [
        "file:///",
        "https://user@example.com",
        "https://example.com/private",
    ] {
        assert!(parse_origin(origin).is_err());
    }
    let mut request: ExtractRequest = serde_json::from_str(
        r##"{"mode":"page_snapshot","origin":"http://127.0.0.1:80","profile_id":"test","selector":"#test"}"##,
    )?;
    assert_eq!(
        request.validate()?.origin().ascii_serialization(),
        "http://127.0.0.1"
    );
    assert_eq!(request.selectors, ["#test"]);
    request.max_bytes = MAX_HTML + 1;
    assert!(request.validate().is_err());
    Ok(())
}
