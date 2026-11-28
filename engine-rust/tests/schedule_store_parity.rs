use numera_core::storage::{
    repo::RepoError,
    schedules::{ScheduleStore, ScheduleStoreError, due_schedules, next_run_at},
};
use serde_json::Value;
use std::{fs, io, path::Path};
mod common;
#[path = "support/platform_text.rs"]
mod platform_text;

fn assert_b04_corruption<T: std::fmt::Debug>(
    result: Result<T, RepoError>,
    path: &Path,
) -> io::Result<()> {
    // B04 deliberately refuses the malformed JSON the source treated as an empty store.
    let RepoError::Io(error) = result.expect_err("B04 must refuse malformed JSON") else {
        panic!("B04 must return a typed corruption error");
    };
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert!(matches!(
        error.get_ref().and_then(|cause| cause.downcast_ref()),
        Some(ScheduleStoreError::Corrupted { path: found, reason })
            if found == path && reason.contains("invalid JSON")
    ));
    assert_eq!(
        fs::read(path)?,
        b"{broken",
        "B04 must preserve the stored bytes"
    );
    Ok(())
}

#[test]
fn schedule_text_admission_matches_original_without_replacing_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    let temporary = common::TempDirectory::new("schedule-text-admission")?;
    // Frozen immutable source observation; all native assertions below remain live.
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "fixtures/characterization/schedule_text_admission_matches_original_without_replacing_bytes.json"
    ))?;
    assert_eq!(cases.len(), 59, "Schedule text observations missing");
    for (index, case) in cases.iter().enumerate() {
        let root = temporary.path().join(format!("native-{index}"));
        fs::create_dir(&root)?;
        let path = root.join("schedules.json");
        let raw: Option<Vec<u8>> = serde_json::from_value(case["raw"].clone())?;
        if let Some(raw) = &raw {
            fs::write(&path, raw)?;
        }
        let store = ScheduleStore::new(root);
        let operation = case["operation"].as_str().ok_or("Operation missing")?;
        let result: Result<Value, RepoError> = match operation {
            "list" => store.list().map(Value::Array),
            "get" => store
                .get("fixture")
                .map(|value| value.unwrap_or(Value::Null)),
            "add" => store.add(
                "added-profile",
                serde_json::json!({"everyHours":1}),
                Some(1000.0),
            ),
            "update" => store
                .update("fixture", &serde_json::json!({"enabled":false}))
                .map(|value| value.unwrap_or(Value::Null)),
            "delete" => store.delete("fixture").map(Value::Bool),
            "claim" => store
                .claim_due("fixture", "fixture-worker", 1000.0)
                .map(Value::Bool),
            "release" => store.release("fixture").map(|()| Value::Null),
            "record" => store
                .record(
                    "fixture",
                    serde_json::json!({"lastRun":1000.0,"lastOutcome":"done"})
                        .as_object()
                        .ok_or("Outcome missing")?
                        .clone(),
                )
                .map(|value| value.unwrap_or(Value::Null)),
            "invalid-update" => store
                .update("fixture", &serde_json::json!({"everyHours":-1}))
                .map(|value| value.unwrap_or(Value::Null)),
            _ => return Err("Unknown schedule operation".into()),
        };
        if raw.as_deref() == Some(b"{broken") {
            assert!(
                case["error"].is_null(),
                "Source syntax case changed: {index}"
            );
            assert_b04_corruption(result, &path)?;
            continue;
        }
        assert_eq!(
            result.is_err(),
            !case["error"].is_null(),
            "Schedule text admission differs: operation={operation} case={index}"
        );
        let mut expected = case["result"].clone();
        let mut after: Option<Vec<u8>> = serde_json::from_value(case["after"].clone())?;
        match result {
            Ok(value) => {
                if operation == "add" {
                    let id = value["id"].as_str().ok_or("Added id missing")?;
                    assert_eq!(id.len(), 12);
                    assert!(id.bytes().all(|byte| byte.is_ascii_hexdigit()));
                    assert_eq!(expected["id"], "aaaaaaaaaaaa");
                    expected["id"] = id.into();
                    let text = String::from_utf8(after.take().ok_or("Added bytes missing")?)?;
                    assert_eq!(text.matches("aaaaaaaaaaaa").count(), 1);
                    after = Some(text.replacen("aaaaaaaaaaaa", id, 1).into_bytes());
                }
                assert_eq!(
                    value, expected,
                    "Schedule result differs: operation={operation} case={index}"
                );
            }
            Err(RepoError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidData => {
                assert_eq!(case["error"], "UnicodeDecodeError")
            }
            Err(RepoError::Message(_)) if operation == "invalid-update" => {
                assert_eq!(case["error"], "ValueError")
            }
            Err(error) => return Err(error.into()),
        }
        let after = after.map(|bytes| {
            if Some(&bytes) == raw.as_ref() {
                bytes
            } else {
                platform_text::written_bytes(bytes)
            }
        });
        assert_eq!(
            fs::read(&path).ok(),
            after,
            "Schedule bytes differ: operation={operation} case={index}"
        );
        if !case["error"].is_null() {
            assert_eq!(
                fs::read(&path).ok(),
                raw,
                "Refused schedule changed evidence"
            );
        }
    }
    temporary.cleanup()?;
    Ok(())
}

#[test]
fn mark_run_matches_original_result_claim_clearing_and_exact_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    let temporary = common::TempDirectory::new("schedule-mark-run")?;
    // Frozen immutable source observation; all native assertions below remain live.
    let cases: Vec<Value> = serde_json::from_str(include_str!(
        "fixtures/characterization/mark_run_matches_original_result_claim_clearing_and_exact_bytes.json"
    ))?;
    assert_eq!(cases.len(), 36, "Public mark-run observations missing");
    for (index, case) in cases.iter().enumerate() {
        let root = temporary.path().join(format!("native-{index}"));
        fs::create_dir(&root)?;
        let path = root.join("schedules.json");
        let raw: Option<Vec<u8>> = serde_json::from_value(case["raw"].clone())?;
        if let Some(raw) = &raw {
            fs::write(&path, raw)?;
        }
        let result = ScheduleStore::new(root).mark_run(
            case["id"].as_str().ok_or("Schedule ID missing")?,
            case["when"].as_f64().ok_or("Run timestamp missing")?,
        );
        if raw.as_deref() == Some(b"{broken") {
            assert!(
                case["error"].is_null(),
                "Source syntax case changed: {index}"
            );
            assert_b04_corruption(result, &path)?;
            continue;
        }
        match result {
            Ok(value) => {
                assert!(
                    case["error"].is_null(),
                    "Mark-run admission differs: case={index}"
                );
                assert_eq!(
                    value.unwrap_or(Value::Null),
                    case["result"],
                    "Mark-run result differs: case={index}"
                );
            }
            Err(RepoError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidData => {
                assert_eq!(case["error"], "UnicodeDecodeError");
            }
            Err(error) => return Err(error.into()),
        }
        let after: Option<Vec<u8>> = serde_json::from_value(case["after"].clone())?;
        let after = after.map(|bytes| {
            if Some(&bytes) == raw.as_ref() {
                bytes
            } else {
                platform_text::written_bytes(bytes)
            }
        });
        assert_eq!(
            fs::read(&path).ok(),
            after,
            "Mark-run bytes differ: case={index}"
        );
        if !case["error"].is_null() {
            assert_eq!(fs::read(&path).ok(), raw, "Refused mark-run changed bytes");
        }
    }
    let root = temporary.path().join("nonfinite");
    fs::create_dir(&root)?;
    let path = root.join("schedules.json");
    let raw = br#"[{"id":"fixture","lastRun":42,"claimedBy":"worker","claimedAt":123}]"#;
    fs::write(&path, raw)?;
    let store = ScheduleStore::new(root);
    for when in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let error = store
            .mark_run("fixture", when)
            .expect_err("Nonfinite run time became null");
        assert_eq!(
            error.to_string(),
            "Schedule run time must be finite; nothing was written"
        );
        assert_eq!(
            fs::read(&path)?,
            raw,
            "Nonfinite run time changed the claim"
        );
    }
    temporary.cleanup()?;
    Ok(())
}

#[test]
fn schedule_claim_is_single_occurrence_and_record_clears_only_its_claim()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/schedule-store.json"))?;
    let cases = fixture["cases"]
        .as_array()
        .ok_or("Schedule cases missing")?;
    assert!(!cases.is_empty());
    for case in cases {
        let temporary = common::TempDirectory::new("schedule-store")?;
        let root = temporary.path().to_path_buf();
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let path = root.join("schedules.json");
            let before = serde_json::to_vec(&case["initial"])?;
            fs::write(&path, &before)?;
            let store = ScheduleStore::new(root.clone());
            let now = case["now"].as_f64().ok_or("Now missing")?;
            let rows = store.list()?;
            assert_eq!(
                serde_json::to_value(due_schedules(&rows, now)?)?,
                case["due"]
            );
            assert_eq!(serde_json::to_value(next_run_at(&rows[0])?)?, case["next"]);
            assert_eq!(
                Value::Bool(fs::read(&path)? == before),
                case["read_unchanged"]
            );
            assert_eq!(
                Value::Bool(store.claim_due("fixture-schedule", "fixture-worker", now)?),
                case["claimed"]
            );
            assert_eq!(serde_json::to_value(store.list()?)?, case["after_claim"]);
            assert_eq!(
                Value::Bool(store.claim_due("fixture-schedule", "second-worker", now + 1.0)?),
                case["again"]
            );
            store.release("fixture-schedule")?;
            assert_eq!(
                store.get("fixture-schedule")?,
                Some(case["released"].clone())
            );
            let outcome = serde_json::json!({"lastRun":now,"lastOutcome":"done","lastError":null});
            assert_eq!(
                store.record(
                    "fixture-schedule",
                    outcome.as_object().ok_or("Outcome missing")?.clone()
                )?,
                Some(case["outcome"].clone())
            );
            assert_eq!(serde_json::to_value(store.list()?)?, case["after_record"]);
            let error = store
                .record(
                    "fixture-schedule",
                    serde_json::json!({"minutes":1})
                        .as_object()
                        .ok_or("Patch missing")?
                        .clone(),
                )
                .err()
                .ok_or("Invalid outcome accepted")?;
            assert_eq!(
                Some(error.to_string().as_str()),
                case["owned_error"].as_str()
            );
            assert!(store.get("missing")?.is_none());
            assert_eq!(
                Value::Bool(store.delete("fixture-schedule")?),
                case["deleted"]
            );
            assert_eq!(
                Value::Bool(store.delete("fixture-schedule")?),
                case["deleted_again"]
            );
            assert_eq!(serde_json::to_value(store.list()?)?, case["final"]);
            Ok(())
        })();
        temporary.cleanup()?;
        result?;
    }
    Ok(())
}
