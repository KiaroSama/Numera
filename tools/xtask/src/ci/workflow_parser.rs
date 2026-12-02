//! The optional parser's installed payload is a required release verification tier.
use super::{Result, bounded_jobs, fail};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const CALL: &str = "./.github/workflows/scrapling-parser.yml";
const VERIFY: &str = "python -I -B tools/scrapling-parser/verify_runtime.py --work-directory \"${{ runner.temp }}/numera-parser-ci\" --output \"build/parser-evidence/report.json\" --architecture \"${{ matrix.architecture }}\" --system \"${{ matrix.system }}\"";

fn action(step: &Value, repository: &str) -> bool {
    step["uses"].as_str().is_some_and(|uses| {
        uses.strip_prefix(repository)
            .and_then(|suffix| suffix.strip_prefix('@'))
            .is_some_and(super::super::canonical_sha)
    })
}

pub fn parser_verification(native: &Value, parser: &Value) -> Result<()> {
    let jobs = native["jobs"].as_object().ok_or("Native jobs missing")?;
    if jobs.get("scrapling-parser") != Some(&json!({"uses": CALL}))
        || jobs.values().filter(|job| job["uses"] == CALL).count() != 1
        || native["jobs"]["required"]["needs"]
            .as_array()
            .is_none_or(|needs| {
                needs
                    .iter()
                    .filter(|name| *name == "scrapling-parser")
                    .count()
                    != 1
            })
    {
        return fail("The parser must be called once and gate Required native verification");
    }
    let events = parser["on"]
        .as_object()
        .ok_or("Parser workflow triggers missing")?;
    if events.keys().map(String::as_str).collect::<BTreeSet<_>>()
        != BTreeSet::from(["workflow_call", "workflow_dispatch"])
        || events.values().any(|event| {
            !event.is_null() && event.as_object().is_none_or(|fields| !fields.is_empty())
        })
        || parser.get("concurrency").is_some()
        || parser["permissions"] != json!({"contents": "read"})
        || parser.to_string().contains("secrets.")
    {
        return fail(
            "Parser verification must be reusable/manual, read-only and independently bounded without caller concurrency",
        );
    }
    bounded_jobs(parser)?;
    let job = &parser["jobs"]["parser"];
    if parser["jobs"]
        .as_object()
        .is_none_or(|jobs| jobs.len() != 1)
        || job["runs-on"] != "${{ matrix.os }}"
        || job["timeout-minutes"] != 20
        || job.get("if").is_some()
        || job.get("needs").is_some()
        || job.get("concurrency").is_some()
        || job.get("permissions").is_some()
        || job["strategy"]["fail-fast"] != false
    {
        return fail("Parser verification must retain an unconditional bounded four-platform job");
    }
    let matrix = job["strategy"]["matrix"]["include"]
        .as_array()
        .ok_or("Parser platform matrix missing")?;
    let rows = matrix
        .iter()
        .map(|row| {
            (
                row["platform"].as_str(),
                row["os"].as_str(),
                row["system"].as_str(),
                row["architecture"].as_str(),
            )
        })
        .collect::<BTreeSet<_>>();
    let expected = [
        ("windows-x64", "windows-2025", "windows", "x64"),
        ("windows-arm64", "windows-11-arm", "windows", "arm64"),
        ("linux-x64", "ubuntu-24.04", "linux", "x64"),
        ("linux-arm64", "ubuntu-24.04-arm", "linux", "arm64"),
    ]
    .into_iter()
    .map(|(platform, os, system, architecture)| {
        (Some(platform), Some(os), Some(system), Some(architecture))
    })
    .collect::<BTreeSet<_>>();
    if matrix.len() != 4
        || rows != expected
        || job["strategy"]["matrix"]
            .as_object()
            .is_none_or(|matrix| matrix.len() != 1)
    {
        return fail("Parser verification requires the reviewed Windows/Linux x64/ARM64 matrix");
    }
    let steps = job["steps"].as_array().ok_or("Parser steps missing")?;
    let unique = |matches: fn(&Value) -> bool| -> Result<&Value> {
        let selected = steps
            .iter()
            .filter(|step| matches(step))
            .collect::<Vec<_>>();
        if selected.len() != 1 {
            return fail("Parser setup, real verification and evidence must each occur once");
        }
        Ok(selected[0])
    };
    let checkout = unique(|step| action(step, "actions/checkout"))?;
    let python = unique(|step| action(step, "actions/setup-python"))?;
    let verify = unique(|step| {
        step["run"]
            .as_str()
            .is_some_and(|run| run.contains("verify_runtime.py"))
    })?;
    let artifact = unique(|step| action(step, "actions/upload-artifact"))?;
    if [checkout, python, verify]
        .iter()
        .any(|step| step.get("if").is_some())
        || checkout["with"] != json!({"persist-credentials":false})
        || python["with"]["python-version"] != "3.13"
        || python["with"]["architecture"] != "${{ matrix.architecture }}"
        || verify["run"]
            .as_str()
            .map(|run| run.split_whitespace().collect::<Vec<_>>().join(" "))
            .as_deref()
            != Some(VERIFY)
        || artifact["if"] != "always()"
        || artifact["with"]["name"] != "scrapling-parser-${{ matrix.platform }}-${{ github.sha }}"
        || artifact["with"]["path"] != "build/parser-evidence/"
        || artifact["with"]["if-no-files-found"] != "error"
        || artifact["with"]["retention-days"] != 7
    {
        return fail(
            "Parser verification lost its pinned bootstrap, actual verifier or exact-source failure evidence",
        );
    }
    live_parser_verification(native)
}

fn live_parser_verification(native: &Value) -> Result<()> {
    let steps = native["jobs"]["live"]["steps"]
        .as_array()
        .ok_or("Live native verification steps missing")?;
    let python = steps
        .iter()
        .enumerate()
        .filter(|(_, step)| step["id"] == "parser-python")
        .collect::<Vec<_>>();
    let verify = steps
        .iter()
        .enumerate()
        .filter(|(_, step)| {
            step["run"]
                .as_str()
                .is_some_and(|run| run.contains("ci acceptance scrapling"))
        })
        .collect::<Vec<_>>();
    if python.len() != 1 || verify.len() != 1 {
        return fail("Production parser acceptance and its bootstrap must each run once");
    }
    let (python_index, python) = python[0];
    let (verify_index, verify) = verify[0];
    let condition = "matrix.engine != 'cloak' || env.CLOAKBROWSER_LICENSE_KEY != ''";
    let command = "cargo run --manifest-path tools/xtask/Cargo.toml --locked -- ci owned --wall 600 --idle 330 -- cargo run --manifest-path tools/xtask/Cargo.toml --locked -- ci acceptance scrapling \"$NUMERA_NATIVE_ENGINE\" \"$RUNNER_TEMP/native-scrapling-acceptance\" \"${{ matrix.engine }}\" \"build/parser-live-${{ matrix.engine }}.json\"";
    if !action(python, "actions/setup-python")
        || python["if"] != condition
        || python["with"] != json!({"python-version":"3.13","architecture":"x64"})
        || verify["if"] != condition
        || verify["shell"] != "bash"
        || verify["run"] != command
        || verify["env"]["NUMERA_SCRAPLING_PYTHON"]
            != "${{ steps.parser-python.outputs.python-path }}"
        || python_index >= verify_index
        || !steps[..python_index]
            .iter()
            .any(|step| step["uses"] == "./.github/actions/native-candidate-acceptance")
        || [python, verify].iter().any(|step| {
            step.get("continue-on-error")
                .is_some_and(|value| value != false)
        })
        || !steps.iter().any(|step| {
            action(step, "actions/upload-artifact")
                && step["if"] == "always()"
                && step["with"]["path"].as_str().is_some_and(|paths| {
                    ["build/parser-live-*.json", "build/parser-live-logs/*.log"]
                        .iter()
                        .all(|path| paths.lines().any(|line| line == *path))
                })
        })
    {
        return fail(
            "Production parser acceptance must use the real bounded native engine, selected bootstrap and retained evidence",
        );
    }
    let static_steps = native["jobs"]["static"]["steps"]
        .as_array()
        .ok_or("Native static steps missing")?;
    let supplemental = "cargo run --manifest-path tools/xtask/Cargo.toml --locked -- ci owned --wall 900 --idle 180 -- cargo test --manifest-path tools/xtask/Cargo.toml --locked --test dependency_update_regressions --test scrapling_workflow_regressions --test scrapling_live_acceptance_regressions -- --test-threads=2 --color=never";
    if static_steps
        .iter()
        .filter(|step| {
            step.get("if").is_none()
                && step
                    .get("continue-on-error")
                    .is_none_or(|value| value == false)
                && step["run"].as_str().is_some_and(|run| {
                    run.split_whitespace().collect::<Vec<_>>().join(" ") == supplemental
                })
        })
        .count()
        != 1
    {
        return fail(
            "Parser supplemental regression tests must execute once in required native static verification",
        );
    }
    Ok(())
}
