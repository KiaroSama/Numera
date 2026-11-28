#![cfg(all(
    feature = "test-support",
    feature = "native-product",
    feature = "native-browser"
))]

use numera_core::{
    browser::runtime::Runtime, ownership::registry::Registry, storage::schedules::ScheduleStore,
};
use serde_json::json;
use std::{fs, path::Path, sync::Arc};
mod common;
use numera_core::{http::scheduler::Scheduler, storage::schedules::ScheduleStoreError};
use sha2::{Digest, Sha256};

fn runtime(root: &Path) -> Runtime {
    Runtime {
        adapter: root.join("unused-browser-adapter"),
        cwd: root.to_owned(),
        home: root.to_owned(),
        logs: root.join("logs"),
        country: None,
        relay: None,
        binary_options: Default::default(),
        registry: None,
        deployment: None,
    }
}

#[test]
fn corrupt_schedules_are_preserved_by_all_operations() {
    let temp =
        common::TempDirectory::new("schedule-corruption").expect("temporary schedule fixture");
    let root = temp.path();
    let path = root.join("schedules.json");
    let store = ScheduleStore::new(root.to_owned());
    let host = "schedule-corruption-test";
    let registry = Arc::new(Registry::new(root.to_owned(), host.into(), None).expect("registry"));
    let scheduler = Scheduler::new(root.to_owned(), None, host.into(), registry, runtime(root))
        .expect("scheduler");
    let request = json!({"everyHours":12,"minutes":5,"preset":"general"});

    assert!(
        store
            .list()
            .expect("missing file initializes empty")
            .is_empty()
    );
    let row = store.add("p1", request.clone(), Some(1000.0)).expect("add");
    let id = row["id"].as_str().expect("schedule ID");
    assert_eq!(
        store.list().expect("list").as_slice(),
        std::slice::from_ref(&row)
    );
    assert_eq!(
        store
            .update(id, &json!({"minutes":7}))
            .expect("update")
            .expect("row")["minutes"]
            .as_f64(),
        Some(7.0)
    );
    assert!(store.delete(id).expect("delete"));
    assert!(store.list().expect("list after delete").is_empty());

    for (bytes, reason) in [
        (&b"[{\"id\":\"schedule-a\""[..], "invalid JSON"),
        (&b"{\"schedules\":[]}"[..], "not an array"),
        (&b"[\xff]"[..], "not UTF-8"),
    ] {
        fs::write(&path, bytes).expect("write corrupt fixture");
        let sha = Sha256::digest(bytes);
        let unchanged = |error: numera_core::storage::repo::RepoError| {
            use numera_core::storage::repo::RepoError;
            match (reason, error) {
                ("not an array", RepoError::InvalidRecord(detail)) => {
                    assert!(detail.contains(reason));
                }
                ("not UTF-8", RepoError::Io(error)) => {
                    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
                    assert!(error.to_string().contains(reason));
                    assert!(
                        error
                            .get_ref()
                            .and_then(|cause| cause.downcast_ref::<ScheduleStoreError>())
                            .is_none()
                    );
                }
                ("invalid JSON", RepoError::Io(error)) => {
                    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
                    assert!(
                        matches!(error.get_ref().and_then(|cause| cause.downcast_ref()),
                        Some(ScheduleStoreError::Corrupted { path: found, reason: detail })
                            if found == &path && detail.contains(reason))
                    );
                }
                _ => panic!("Unexpected schedule error"),
            }
            let after = fs::read(&path).expect("read original bytes");
            assert_eq!(after, bytes);
            assert_eq!(Sha256::digest(&after), sha);
        };
        unchanged(store.list().expect_err("list corruption"));
        unchanged(
            store
                .add("p1", request.clone(), Some(1000.0))
                .expect_err("add corruption"),
        );
        unchanged(
            store
                .update("schedule-a", &json!({"minutes":7}))
                .expect_err("update corruption"),
        );
        unchanged(store.delete("schedule-a").expect_err("delete corruption"));
        unchanged(scheduler.tick().expect_err("tick corruption"));
    }
}
