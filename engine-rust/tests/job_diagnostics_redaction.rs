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

#[test]
fn existing_proxy_credentials_and_legacy_arguments_are_not_diagnostics() {
    let value = json!({
        "proxy":{"user":"synthetic-existing-user","pass":"synthetic-existing-pass"},
        "details":{"proxy_username":"synthetic-existing-alias"},
        "argv":["pool","edit","fixture","--user","synthetic-argv-user",
            "--pass=synthetic-inline-pass","--label","ordinary label"],
        "message":"retained diagnostic"
    });
    let safe = redact(&value.to_string(), None);
    let parsed: Value = serde_json::from_str(&safe).expect("redacted diagnostic JSON");
    assert_eq!(parsed["proxy"]["user"], REDACTED);
    assert_eq!(parsed["proxy"]["pass"], REDACTED);
    assert_eq!(parsed["details"]["proxy_username"], REDACTED);
    assert_eq!(parsed["argv"][4], REDACTED);
    assert_eq!(parsed["argv"][5], "--pass=[REDACTED]");
    assert_eq!(parsed["argv"][7], "ordinary label");
    assert_eq!(parsed["message"], "retained diagnostic");
    assert!(!safe.contains("synthetic-"));
    assert_eq!(redact("proxy_user=synthetic-plain-user", None), REDACTED);
}

#[test]
fn netscape_cookie_exports_and_headerless_tail_rows_are_not_diagnostics() -> io::Result<()> {
    let rows = [json!({
        "domain":".example.test", "path":"/", "expires":-1,
        "name":"session", "value":"synthetic-netscape-cookie", "httpOnly":true,
        "secure":true
    })];
    let netscape = numera_core::browser::cookie_format::to_netscape(&rows)?;
    let row = netscape.lines().last().expect("Netscape cookie row");
    let export = json!({
        "profile_id":"fixture", "format":"netscape", "count":1,
        "filename":"fixture-cookies.txt", "content":netscape
    });
    let wrapped = json!({"tail":[export.to_string(), row, {"content":row}]});
    for input in [
        netscape.as_str(),
        row,
        &export.to_string(),
        &wrapped.to_string(),
    ] {
        assert!(!redact(input, None).contains("synthetic-netscape-cookie"));
        let mut persisted = String::new();
        filter_stream(input.as_bytes(), |safe| {
            persisted.push_str(safe);
            persisted.push('\n');
            Ok(())
        })?;
        assert!(!persisted.contains("synthetic-netscape-cookie"));
    }
    let safe: Value =
        serde_json::from_str(&redact(&export.to_string(), None)).map_err(io::Error::other)?;
    assert_eq!(safe["count"], 1);
    assert_eq!(safe["format"], "netscape");
    assert_eq!(safe["content"], REDACTED);
    let unusual = format!("{netscape}synthetic-export-continuation\n");
    let mut persisted = String::new();
    filter_stream(unusual.as_bytes(), |safe| {
        persisted.push_str(safe);
        Ok(())
    })?;
    assert!(!persisted.contains("synthetic-"));
    assert!(persisted.contains("Cookie export omitted"));
    assert_eq!(
        redact("ordinary\ttab-separated\tdiagnostic", None),
        "ordinary\ttab-separated\tdiagnostic"
    );
    Ok(())
}

#[test]
fn workflow_results_remain_separate_from_detached_diagnostics() -> io::Result<()> {
    let result = json!({
        "schema_version":1, "workflow_id":"extract-fixture", "outcome":"succeeded",
        "artifacts":[{"result":{"rows":[{"text":"synthetic-selected-page-content"}]}}],
        "result":{"rows":[{"text":"synthetic-direct-selected-content"}]}
    });
    for payload in [result.clone(), json!({"wrapped":result.to_string()})] {
        let input = serde_json::to_string_pretty(&payload).map_err(io::Error::other)?;
        let mut persisted = String::new();
        filter_stream(input.as_bytes(), |safe| {
            persisted.push_str(safe);
            Ok(())
        })?;
        assert!(!persisted.contains("synthetic-"));
        assert!(persisted.contains("succeeded"));
        assert!(persisted.contains("extract-fixture"));
    }
    let safe: Value =
        serde_json::from_str(&redact(&result.to_string(), None)).map_err(io::Error::other)?;
    assert_eq!(safe["artifacts"], REDACTED);
    assert_eq!(safe["result"]["rows"], REDACTED);
    assert_eq!(safe["outcome"], "succeeded");
    // Projection does not mutate a foreground result or an approved run store.
    assert_eq!(
        result["artifacts"][0]["result"]["rows"][0]["text"],
        "synthetic-selected-page-content"
    );
    Ok(())
}
