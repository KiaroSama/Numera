use super::*;
use crate::{ownership::registry::Registry, storage::archive_paths::Staging};

fn extraction(id: &str) -> Value {
    json!({
        "id":id,"name":"Extraction","schema_version":1,"revision":1,
        "mode":"extract","profile_ids":["fixture"],
        "origins":["https://example.org"],
        "steps":[{"origin":"https://example.org","selector":"main"}]
    })
}

fn qa(id: &str) -> Value {
    json!({
        "id":id,"name":"QA","mode":"qa",
        "steps":[{"action":"navigate","target":"http://127.0.0.1:12345/"}]
    })
}

#[test]
fn shared_delete_removes_extraction_definition_and_preserves_run_history() -> io::Result<()> {
    let mut temporary = Staging::new(&std::env::temp_dir(), "workflow-delete-extract-")?;
    let root = temporary.path()?;
    let store = Workflows(root);
    store.save_definition(extraction("extract-fixture"))?;
    store.save_definition(qa("qa-fixture"))?;
    let product = product::ProductStore(root);
    let definition = product.load("extract-fixture")?;
    let run = product.begin(&definition, crate::native_entry::now()?)?;
    let history = root
        .join("product-workflow-runs")
        .join(format!("{}.json", run.run_id));
    let original_history = fs::read(&history)?;

    store.delete("extract-fixture")?;

    assert!(!root.join("product-workflows/extract-fixture.json").exists());
    assert_eq!(store.list_all()?.len(), 1);
    assert_eq!(store.list_all()?[0]["id"], "qa-fixture");
    assert_eq!(fs::read(&history)?, original_history);
    assert_eq!(
        product
            .begin(&definition, 2.0)
            .err()
            .map(|error| error.kind()),
        Some(io::ErrorKind::NotFound),
        "A previously loaded definition cannot start a new run after deletion"
    );
    let repo = ProfileRepo::new(root.into(), None);
    let sessions = Registry::new(root.into(), "fixture-host".into(), None)?;
    let browser = Automation {
        repo: &repo,
        sessions: &sessions,
        runtime: None,
    };
    let completed = product
        .execute(
            &browser,
            &definition,
            &["fixture".into()],
            &Default::default(),
            run,
            || false,
        )
        .map_err(io::Error::other)?;
    assert_eq!(completed.status, product::RunStatus::Completed);
    let saved = product.runs()?;
    assert_eq!(saved[0].workflow_revision, 1);
    assert_eq!(saved[0].run_id, completed.run_id);
    assert_eq!(saved[0].status, product::RunStatus::Completed);
    assert_eq!(
        store
            .delete("extract-fixture")
            .expect_err("an already removed definition must remain absent")
            .kind(),
        io::ErrorKind::NotFound
    );
    temporary.cleanup()
}

#[test]
fn shared_delete_preserves_other_modes_and_refuses_ambiguous_duplicate_ids() -> io::Result<()> {
    let mut temporary = Staging::new(&std::env::temp_dir(), "workflow-delete-boundary-")?;
    let root = temporary.path()?;
    let store = Workflows(root);
    store.save_definition(extraction("extract-fixture"))?;
    store.save_definition(qa("qa-fixture"))?;
    let product_path = root.join("product-workflows/extract-fixture.json");
    let product_bytes = fs::read(&product_path)?;
    assert_eq!(store.admit_qa("qa-fixture")?.id, "qa-fixture");
    store.delete("qa-fixture")?;
    assert_eq!(
        store.admit_qa("qa-fixture").err().map(|error| error.kind()),
        Some(io::ErrorKind::NotFound)
    );
    assert_eq!(fs::read(&product_path)?, product_bytes);
    assert_eq!(store.list_all()?.len(), 1);

    let conflicting_path = root.join("workflows/extract-fixture.json");
    let conflict = serde_json::to_vec(&qa("extract-fixture"))?;
    fs::write(&conflicting_path, &conflict)?;
    assert!(store.delete("extract-fixture").is_err());
    assert_eq!(fs::read(&product_path)?, product_bytes);
    assert_eq!(fs::read(&conflicting_path)?, conflict);
    assert!(store.delete("../extract-fixture").is_err());
    assert_eq!(fs::read(&product_path)?, product_bytes);
    temporary.cleanup()
}
