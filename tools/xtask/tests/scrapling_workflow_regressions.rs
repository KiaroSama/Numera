use numera_xtask::ci::{self, workflow};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn document(name: &str) -> ci::Result<Value> {
    workflow::parse(&fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.github/workflows")
            .join(format!("{name}.yml")),
    )?)
}

#[test]
fn real_parser_verification_is_a_transitive_release_prerequisite() -> ci::Result<()> {
    let native = document("native-ci")?;
    workflow::native_automatic(&native)?;
    workflow::parser_verification(&native, &document("scrapling-parser")?)?;
    workflow::versioned_release(&document("release")?)?;
    Ok(())
}

#[test]
fn parser_caller_cannot_disappear_skip_or_duplicate_verification() -> ci::Result<()> {
    let native = document("native-ci")?;
    let parser = document("scrapling-parser")?;
    workflow::parser_verification(&native, &parser)?;
    for damage in [
        "missing-both",
        "missing-needs",
        "wrong-call",
        "duplicate-call",
        "conditional",
        "softened",
        "secrets",
    ] {
        let mut changed = native.clone();
        match damage {
            "missing-both" | "missing-needs" => {
                changed["jobs"]["required"]["needs"]
                    .as_array_mut()
                    .ok_or("Required dependencies missing")?
                    .retain(|name| name != "scrapling-parser");
                if damage == "missing-both" {
                    changed["jobs"]
                        .as_object_mut()
                        .ok_or("Jobs missing")?
                        .remove("scrapling-parser");
                    // The generic tier inventory alone accepts this dangerous coordinated removal.
                    workflow::native_automatic(&changed)?;
                }
            }
            "wrong-call" => {
                changed["jobs"]["scrapling-parser"]["uses"] =
                    json!("./.github/workflows/unreviewed.yml")
            }
            "duplicate-call" => {
                changed["jobs"]["duplicate-parser"] = changed["jobs"]["scrapling-parser"].clone()
            }
            "conditional" => changed["jobs"]["scrapling-parser"]["if"] = json!("false"),
            "softened" => changed["jobs"]["scrapling-parser"]["continue-on-error"] = json!(true),
            "secrets" => changed["jobs"]["scrapling-parser"]["secrets"] = json!("inherit"),
            _ => unreachable!(),
        }
        assert!(
            workflow::parser_verification(&changed, &parser).is_err(),
            "Accepted {damage}"
        );
    }
    Ok(())
}

#[test]
fn parser_matrix_and_real_execution_remain_required_without_parent_cancellation() -> ci::Result<()>
{
    let native = document("native-ci")?;
    let parser = document("scrapling-parser")?;
    workflow::parser_verification(&native, &parser)?;
    for damage in [
        "push",
        "pull-request",
        "concurrency",
        "job-concurrency",
        "conditional",
        "softened",
        "missing-platform",
        "duplicate-platform",
        "wrong-architecture",
        "unbounded",
        "python",
        "skip-verifier",
        "missing-verifier",
        "duplicate-verifier",
        "weakened-verifier",
        "missing-evidence",
        "success-only-evidence",
        "optional-evidence",
        "wrong-source",
    ] {
        let mut changed = parser.clone();
        match damage {
            "push" => changed["on"]["push"] = Value::Null,
            "pull-request" => changed["on"]["pull_request"] = Value::Null,
            "concurrency" => changed["concurrency"] = native["concurrency"].clone(),
            "job-concurrency" => {
                changed["jobs"]["parser"]["concurrency"] = native["concurrency"].clone()
            }
            "conditional" => changed["jobs"]["parser"]["if"] = json!("false"),
            "softened" => changed["jobs"]["parser"]["continue-on-error"] = json!(true),
            "missing-platform" => {
                changed["jobs"]["parser"]["strategy"]["matrix"]["include"]
                    .as_array_mut()
                    .ok_or("Matrix missing")?
                    .remove(0);
            }
            "duplicate-platform" => {
                changed["jobs"]["parser"]["strategy"]["matrix"]["include"][1] =
                    changed["jobs"]["parser"]["strategy"]["matrix"]["include"][0].clone()
            }
            "wrong-architecture" => {
                changed["jobs"]["parser"]["strategy"]["matrix"]["include"][1]["architecture"] =
                    json!("x64")
            }
            "unbounded" => changed["jobs"]["parser"]["timeout-minutes"] = Value::Null,
            _ => {
                let steps = changed["jobs"]["parser"]["steps"]
                    .as_array_mut()
                    .ok_or("Steps missing")?;
                let verify = steps
                    .iter()
                    .position(|step| {
                        step["run"]
                            .as_str()
                            .is_some_and(|run| run.contains("verify_runtime.py"))
                    })
                    .ok_or("Verifier missing")?;
                let evidence = steps
                    .iter()
                    .position(|step| {
                        step["uses"]
                            .as_str()
                            .is_some_and(|uses| uses.starts_with("actions/upload-artifact@"))
                    })
                    .ok_or("Evidence missing")?;
                match damage {
                    "wrong-source" => {
                        let checkout = steps
                            .iter_mut()
                            .find(|step| {
                                step["uses"]
                                    .as_str()
                                    .is_some_and(|uses| uses.starts_with("actions/checkout@"))
                            })
                            .ok_or("Checkout missing")?;
                        checkout["with"]["ref"] = json!("main");
                    }
                    "python" => {
                        let python = steps
                            .iter_mut()
                            .find(|step| {
                                step["uses"]
                                    .as_str()
                                    .is_some_and(|uses| uses.starts_with("actions/setup-python@"))
                            })
                            .ok_or("Python missing")?;
                        python["with"]["architecture"] = json!("x64");
                    }
                    "skip-verifier" => steps[verify]["if"] = json!("false"),
                    "missing-verifier" => {
                        steps.remove(verify);
                    }
                    "duplicate-verifier" => steps.push(steps[verify].clone()),
                    "weakened-verifier" => steps[verify]["run"] = json!("echo verify_runtime.py"),
                    "missing-evidence" => {
                        steps.remove(evidence);
                    }
                    "success-only-evidence" => steps[evidence]["if"] = json!("success()"),
                    "optional-evidence" => {
                        steps[evidence]["with"]["if-no-files-found"] = json!("warn")
                    }
                    _ => unreachable!(),
                }
            }
        }
        assert!(
            workflow::parser_verification(&native, &changed).is_err(),
            "Accepted {damage}"
        );
    }
    Ok(())
}

#[test]
fn required_parser_failure_or_skip_blocks_an_otherwise_successful_release() -> ci::Result<()> {
    let native = document("native-ci")?;
    let mut needs = serde_json::Map::new();
    for name in native["jobs"]["required"]["needs"]
        .as_array()
        .ok_or("Required dependencies missing")?
    {
        needs.insert(
            name.as_str().ok_or("Dependency name invalid")?.into(),
            json!({"result": "success"}),
        );
    }
    assert!(needs.contains_key("scrapling-parser"));
    let needs = Value::Object(needs);
    workflow::successful_needs(&needs)?;
    for result in ["failure", "skipped", "cancelled"] {
        let mut changed = needs.clone();
        changed["scrapling-parser"]["result"] = json!(result);
        assert!(
            workflow::successful_needs(&changed).is_err(),
            "Accepted parser {result}"
        );
    }
    Ok(())
}
