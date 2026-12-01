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

#[test]
fn schedule_http_corruption_is_actionable_and_preserves_all_original_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use numera_core::http::schedule_routes::router;
    use std::time::Duration;
    use tower::ServiceExt;

    let temporary = common::TempDirectory::new("schedule-corruption-http")?;
    let root = temporary.path();
    fs::create_dir(root.join("dashboard"))?;
    fs::write(
        root.join("dashboard/profile.json"),
        br#"{"id":"profile","name":"Fixture"}"#,
    )?;
    let path = root.join("schedules.json");
    let original = br#"[{"id":"schedule","profileId":"profile""#;
    fs::write(&path, original)?;
    let digest = Sha256::digest(original);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    runtime.block_on(async {
        for (method, route, body) in [
            ("GET", "/api/schedules", json!(null)),
            (
                "POST",
                "/api/schedules",
                json!({"profileId":"profile","everyHours":12,"minutes":5}),
            ),
            ("PUT", "/api/schedules/schedule", json!({"minutes":2})),
            ("DELETE", "/api/schedules/schedule", json!(null)),
        ] {
            let request = Request::builder()
                .method(method)
                .uri(route)
                .header("authorization", "Bearer fixture-api")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&body)?))?;
            let response = tokio::time::timeout(
                Duration::from_secs(5),
                router(root.into(), "fixture-api").oneshot(request),
            )
            .await??;
            assert_eq!(response.status(), 500);
            let bytes = to_bytes(response.into_body(), 8192).await?;
            let body: serde_json::Value = serde_json::from_slice(&bytes)?;
            assert_eq!(body["code"], "schedule_store_corrupted");
            assert_eq!(body["preserved"], true);
            let detail = body["detail"].as_str().ok_or("Corruption detail missing")?;
            assert!(detail.contains("schedules.json") && detail.contains("Back up"));
            assert!(detail.contains("invalid JSON at line"));
            assert_eq!(fs::read(&path)?, original);
            assert_eq!(Sha256::digest(fs::read(&path)?), digest);
        }
        Ok::<(), Box<dyn std::error::Error>>(())
    })?;
    temporary.cleanup()?;
    Ok(())
}

#[test]
fn schedule_http_does_not_label_unrelated_io_as_corruption()
-> Result<(), Box<dyn std::error::Error>> {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use numera_core::http::schedule_routes::router;
    use std::time::Duration;
    use tower::ServiceExt;

    let temporary = common::TempDirectory::new("schedule-unrelated-io")?;
    let root = temporary.path();
    // Reading a directory instead of the file fails on every supported host,
    // without depending on permission bits or elevated test-user privileges.
    fs::create_dir(root.join("schedules.json"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    runtime.block_on(async {
        let request = Request::builder()
            .uri("/api/schedules")
            .header("authorization", "Bearer fixture-api")
            .body(Body::empty())?;
        let response = tokio::time::timeout(
            Duration::from_secs(5),
            router(root.into(), "fixture-api").oneshot(request),
        )
        .await??;
        assert_eq!(response.status(), 500);
        let bytes = to_bytes(response.into_body(), 8192).await?;
        assert_eq!(&bytes[..], b"Internal Server Error");
        assert!(root.join("schedules.json").is_dir());
        Ok::<(), Box<dyn std::error::Error>>(())
    })?;
    temporary.cleanup()?;
    Ok(())
}
