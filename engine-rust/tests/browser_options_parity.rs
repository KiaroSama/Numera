use numera_core::{
    browser::{options, provider::UnsupportedBackend},
    models::Profile,
};
use serde_json::Value;

#[test]
fn dns_options_match_original_whitespace_and_refusals() -> Result<(), Box<dyn std::error::Error>> {
    // Frozen execution of the immutable source; native assertions below remain live.
    let rows: Vec<Value> = serde_json::from_str(include_str!(
        "fixtures/characterization/dns_options_match_original_whitespace_and_refusals.json"
    ))?;
    assert_eq!(rows.len(), 126, "DNS option observations missing");
    for (index, row) in rows.iter().enumerate() {
        let profile = Profile::from_record(&row["input"])?;
        let before = serde_json::to_value(&profile)?;
        for backend in ["playwright", "patchright", "cloak", "camoufox"] {
            let actual = options::build(&profile, backend, "user-data/a", true, &[], &[], None);
            let refuses = backend != "camoufox" && row["result"]["error"].is_string();
            assert_eq!(
                actual.is_err(),
                refuses,
                "DNS launch options differ: {index}/{backend}/admission"
            );
            if refuses {
                let error = actual.expect_err("DNS launch options differ: refusal missing");
                assert_eq!(
                    error.kind(),
                    std::io::ErrorKind::InvalidInput,
                    "DNS launch options differ: {index}/{backend}/error kind"
                );
                assert_eq!(
                    error.to_string(),
                    row["result"]["error"].as_str().ok_or("Refusal missing")?,
                    "DNS launch options differ: {index}/{backend}/refusal"
                );
                continue;
            }
            let actual = actual?;
            let mut baseline = profile.clone();
            baseline.dns.clear();
            let mut expected =
                options::build(&baseline, backend, "user-data/a", true, &[], &[], None)?;
            if backend != "camoufox" {
                let dns: Vec<Value> = serde_json::from_value(row["result"]["args"].clone())?;
                let arguments = expected["args"]
                    .as_array_mut()
                    .ok_or("Launch args missing")?;
                let position = if backend == "cloak" { 4 } else { 5 };
                arguments.splice(position..position, dns);
            }
            assert_eq!(
                actual, expected,
                "DNS launch options differ: {index}/{backend}"
            );
        }
        assert_eq!(
            serde_json::to_value(&profile)?,
            before,
            "Native DNS options changed input"
        );
    }
    Ok(())
}

#[test]
fn effective_sdk_options_match_retained_launch_boundary() -> Result<(), Box<dyn std::error::Error>>
{
    let document: Value = serde_json::from_str(include_str!("fixtures/browser-options.json"))?;
    let cases = document["cases"]
        .as_array()
        .ok_or("Browser option cases missing")?;
    assert_eq!(cases.len(), 40);
    let mut rejected = 0;
    for case in cases {
        let profile = Profile::from_record(&case["input"])?;
        let extras: Vec<String> = serde_json::from_value(case["extra_args"].clone())?;
        let backend = case["backend"].as_str().ok_or("Backend missing")?;
        let actual = options::build(
            &profile,
            backend,
            "user-data/a",
            case["headless"].as_bool().ok_or("Headless missing")?,
            &extras,
            &[],
            None,
        );
        if backend == "camoufox" && matches!(profile.fingerprint.os.as_str(), "android" | "ios") {
            assert_eq!(
                case["expected"]["os"], "windows",
                "Frozen fallback {}",
                case["name"]
            );
            let error = actual.expect_err("Camoufox must reject the frozen mobile fallback case");
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
            let unsupported = error
                .get_ref()
                .and_then(|source| source.downcast_ref::<UnsupportedBackend>())
                .ok_or("Typed Camoufox capability error missing")?;
            assert_eq!(unsupported.0.requested_os, profile.fingerprint.os);
            assert!(unsupported.0.effective_os.is_none());
            rejected += 1;
            continue;
        }
        let mut actual = actual?;
        let fields = actual
            .as_object_mut()
            .ok_or("SDK options must be an object")?;
        if backend == "camoufox" {
            assert_eq!(fields.remove("profile_id"), Some(Value::String(profile.id)));
            assert_eq!(
                fields.remove("profile_seed"),
                Some(Value::Number(profile.fingerprint.seed))
            );
        } else {
            assert_eq!(
                fields.remove("chromium_sandbox"),
                Some(Value::Bool(true)),
                "SDK sandbox {}",
                case["name"]
            );
        }
        assert_eq!(actual, case["expected"], "SDK options {}", case["name"]);
    }
    assert_eq!(
        rejected, 4,
        "Both Camoufox mobile OSes must be rejected in headed and headless modes"
    );
    Ok(())
}
