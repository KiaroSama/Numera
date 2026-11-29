#![cfg(feature = "test-support")]

use numera_core::job_supervisor::diagnostics_testing::{filter_stream, redact};
use serde_json::{Value, json};
use std::io;

const REDACTED: &str = "[REDACTED]";

#[test]
fn the_pipe_filter_redacts_pretty_json_and_drops_incomplete_frames() -> io::Result<()> {
    let pretty = json!({
        "message":"stdout continues",
        "cookies":[{"name":"sid","value":"synthetic-pretty-stdout-cookie"}],
        "headers":{"Authorization":["synthetic-pretty-stdout-auth"]}
    });
    let stdout = serde_json::to_string_pretty(&pretty).map_err(io::Error::other)?;
    let stderr = concat!(
        "ordinary stderr\n",
        "{\n    \"token\": [\n",
        "    \"synthetic-incomplete-stderr-token\"\n"
    );
    for input in [stdout.as_str(), stderr] {
        let mut persisted = String::new();
        filter_stream(input.as_bytes(), |safe| {
            persisted.push_str(safe);
            persisted.push('\n');
            Ok(())
        })?;
        assert!(!persisted.contains("synthetic-"));
        if input == stdout {
            let value: Value = serde_json::from_str(&persisted).map_err(io::Error::other)?;
            assert_eq!(value["message"], "stdout continues");
            assert_eq!(value["cookies"], REDACTED);
        } else {
            assert!(persisted.contains("ordinary stderr"));
            assert!(persisted.contains("Incomplete structured diagnostic omitted"));
        }
    }
    Ok(())
}

#[test]
fn redacts_using_original_field_name_and_suppresses_flat_credential_lines() {
    let value = json!({"password":"synthetic-hidden-value","other":"kept"});
    let safe = redact(&value.to_string(), Some("password"));
    assert!(!safe.contains("synthetic-hidden-value"));
    assert!(safe.contains("kept"));
    assert_eq!(
        redact("failure password=multiple separate words", Some("password")),
        REDACTED
    );
}

#[test]
fn recursively_redacts_wrapped_json_and_escaped_credentials() {
    let nested = json!({"headers":[{"Authorization":"Bearer opaque marker","Cookie":"sid=fixture-cookie"}],"details":"{\"password\":\"fixture spaced password\",\"proxy\":\"https://fixture-user:fixture-pass@localhost\",\"token\":1234}","message":"retained text"});
    let safe = redact(&nested.to_string(), None);
    assert!(safe.contains("retained text"));
    assert!(serde_json::from_str::<Value>(&safe).is_ok());
    for sentinel in [
        "opaque marker",
        "fixture-cookie",
        "fixture spaced password",
        "fixture-user",
        "fixture-pass",
        "1234",
    ] {
        assert!(!safe.contains(sentinel));
    }
    assert_eq!(redact("stderr Cookie: sid=fixture-cookie", None), REDACTED);
    assert!(
        !redact(r#"  "stderr": "{\"cookie\":\"fixture-cookie\"}","#, None)
            .contains("fixture-cookie")
    );
}
