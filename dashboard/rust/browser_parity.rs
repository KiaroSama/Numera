use super::*;
use crate::release_controls::profile_path;

const SCRAPLING: &str = "/api/integrations/scrapling";
const WORKFLOWS: &str = "/api/workflows";
const RUNS: &str = "/api/workflows/runs";

fn extraction_id() -> Result<String, ApiError> {
    let crypto = Reflect::get(window().as_ref(), &JsValue::from_str("crypto")).map_err(network)?;
    let bytes = js_sys::Uint8Array::new_with_length(16);
    call(&crypto, "getRandomValues", &[bytes.clone().into()]).map_err(network)?;
    Ok(format!(
        "extract-{}",
        bytes
            .to_vec()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    ))
}

async fn array(path: &str, key: &str) -> Result<Value, String> {
    let v = request("GET", path, None).await.map_err(|e| e.message)?;
    if v[key].is_array() {
        Ok(v[key].clone())
    } else {
        Err(format!("The engine did not return {key}."))
    }
}

pub(super) async fn load_runs() {
    let runs = array(RUNS, "runs").await;
    if alive() {
        change(|a| a.workflow_runs = runs);
    }
}

pub(super) async fn load_workflows() {
    let defs = array(WORKFLOWS, "workflows").await;
    if alive() {
        change(|a| a.workflow_defs = defs);
    }
    load_runs().await;
}

pub(super) async fn load_scrapling() {
    let status = request("GET", &format!("{SCRAPLING}/status"), None)
        .await
        .and_then(|v| {
            if v["auto_update"].is_boolean() {
                Ok(v)
            } else {
                Err(fail("The engine did not return Scrapling status."))
            }
        })
        .map_err(|e| e.message);
    if alive() {
        change(|a| a.scrapling = status);
    }
}

pub(super) async fn apply_scrapling() -> Result<(), ApiError> {
    let result = request("POST", &format!("{SCRAPLING}/updates/apply"), None).await;
    load_scrapling().await;
    result.map(|_| ())
}

pub(super) async fn load_core() {
    let core = request("GET", "/api/providers/numera-core-v2", None)
        .await
        .and_then(|v| {
            if !matches!(s(&v, "status"), "missing" | "incompatible" | "installed")
                || v["contract_major"] != 2
            {
                Err(fail(
                    "The engine did not return a valid NCB-2 provider descriptor.",
                ))
            } else {
                Ok(v)
            }
        })
        .map_err(|e| e.message);
    if alive() {
        change(|a| a.core_v2 = core);
    }
}

pub(super) async fn load_profile(a: &App, id: &str) {
    if a.editor.as_ref().is_none_or(|ed| ed.draft["_new"] == true) {
        return;
    }
    let Some(path) = profile_path(id, "/capabilities") else {
        return;
    };
    let capabilities = request("GET", &path, None)
        .await
        .and_then(|report| {
            if report["compatible"].is_boolean() && report["fields"].is_object() {
                Ok(report)
            } else {
                Err(fail("The engine did not return profile capabilities."))
            }
        })
        .map_err(|e| e.message);
    if !alive() {
        return;
    }
    change(|now| {
        if now.editor_matches(a.editor_session, id)
            && let Some(ed) = now.editor.as_mut()
        {
            ed.capabilities = Some(capabilities);
        }
    });
    draw();
    if a.editor
        .as_ref()
        .is_some_and(|ed| camoufox_profile(&ed.base, a.default_engine()))
    {
        let _ = identity(a, id, false).await;
    }
}

pub(super) async fn identity(a: &App, id: &str, regenerate: bool) -> Result<(), ApiError> {
    let suffix = if regenerate {
        "/effective-identity/regenerate"
    } else {
        "/effective-identity"
    };
    let path = profile_path(id, suffix).ok_or_else(|| fail("Invalid profile ID."))?;
    let method = if regenerate { "POST" } else { "GET" };
    let result = request(method, &path, None).await;
    let record = match result {
        Ok(value) if regenerate => {
            if value["profile_id"] == id
                && (value["pending"] == true || value["ok"] == true && value["queued"] == true)
            {
                Ok(json!({"queued":true}))
            } else {
                return Err(fail("The engine did not confirm identity regeneration."));
            }
        }
        Ok(record) if record.is_null() => Ok(Value::Null),
        Ok(record) if record["profile_id"] == id && record["generator_version"].is_string() => Ok(
            json!({"schema_version":record["schema_version"],"generator_version":record["generator_version"],"created_at":record["created_at"],"updated_at":record["updated_at"],"migration_status":record["migration_status"],"migration_reason":record["migration_reason"]}),
        ),
        Ok(_) => Err("The engine did not return persisted identity metadata.".into()),
        Err(error) if regenerate => return Err(error),
        Err(error) => Err(error.message),
    };
    if alive() {
        change(|now| {
            if now.editor_matches(a.editor_session, id)
                && let Some(ed) = now.editor.as_mut()
            {
                ed.identity = Some(record);
            }
        });
        draw();
    }
    Ok(())
}

fn target<'a>(
    a: &'a App,
    prefix: &str,
    running: bool,
) -> Result<(&'a str, String, &'a str), ApiError> {
    let f = &a.parity_form;
    let id = s(f, &format!("{prefix}_profile"));
    if !a
        .profiles
        .iter()
        .any(|p| p["id"] == id && (!running || p["status"] == "running"))
    {
        return Err(fail(if running {
            "Choose a running profile."
        } else {
            "Choose a saved profile."
        }));
    }
    let origin = s(f, &format!("{prefix}_origin")).trim();
    let url = url::Url::parse(origin)
        .map_err(|_| fail("Enter a page origin with http:// or https://."))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || origin.len() > 2048
    {
        return Err(fail(
            "Enter only the authorized page origin, without a path, query or credentials.",
        ));
    }
    let selector = s(f, &format!("{prefix}_selector")).trim();
    if selector.is_empty() || selector.len() > 512 {
        return Err(fail("Enter a CSS selector of 1 to 512 bytes."));
    }
    Ok((id, url.origin().ascii_serialization(), selector))
}

fn workflow_path(base: &str, id: &str, action: &str) -> Result<String, ApiError> {
    if !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        Ok(format!("{base}/{id}/{action}"))
    } else {
        Err(fail("Invalid workflow ID."))
    }
}

pub(super) async fn dispatch(action: &str, id: &str, a: &App) -> Result<bool, ApiError> {
    if !a.live() {
        return Ok(false);
    }
    match action {
        "provider-refresh" => load_core().await,
        "scrapling-refresh" => load_scrapling().await,
        "scrapling-apply" => confirm(
            "scrapling-apply",
            vec![],
            "Update Scrapling",
            "The engine will download and verify the runtime before activating it.",
            "Update now",
        ),
        "scrapling-check" | "scrapling-auto" => {
            let (method, path, body) = match action {
                "scrapling-check" => ("POST", "check", None),
                _ => {
                    let Some(on) = a
                        .scrapling
                        .as_ref()
                        .ok()
                        .and_then(|v| v["auto_update"].as_bool())
                    else {
                        return Err(fail("Load Scrapling status before updating preferences."));
                    };
                    ("PUT", "config", Some(json!({"auto_update":!on})))
                }
            };
            let result = request(method, &format!("{SCRAPLING}/updates/{path}"), body).await;
            load_scrapling().await;
            result?;
        }
        "scrapling-extract" => {
            let (profile, origin, selector) = target(a, "extract", true)?;
            let job_id = extraction_id()?;
            change(|a| {
                a.scrapling_preview = Ok(Value::Null);
                a.scrapling_extraction = Some(ScraplingExtraction {
                    job_id: job_id.clone(),
                    cancel_pending: false,
                    cancel_requested: false,
                });
            });
            draw();
            let body = json!({
                "schema_version":1,"job_id":job_id,"profile_id":profile,
                "origin":origin,"selector":selector,"mode":"page_snapshot"
            });
            let result = request("POST", &format!("{SCRAPLING}/extract"), Some(body))
                .await
                .and_then(|v| {
                    if v["rows"].is_array()
                        && v["job_id"] == job_id
                        && matches!(
                            s(&v, "status"),
                            "succeeded"
                                | "invalid_selector"
                                | "unavailable"
                                | "failed"
                                | "cancelled"
                                | "outcome_unknown"
                        )
                    {
                        Ok(v)
                    } else {
                        Err(fail(
                            "The engine did not return a matching extraction result.",
                        ))
                    }
                })
                .map_err(|e| e.message);
            if alive() {
                change(|a| {
                    if a.scrapling_extraction
                        .as_ref()
                        .is_some_and(|job| job.job_id == job_id)
                    {
                        a.scrapling_preview = result;
                        a.scrapling_extraction = None;
                    }
                });
            }
        }
        "scrapling-extract-cancel" => {
            let Some(job) = a
                .scrapling_extraction
                .as_ref()
                .filter(|job| job.job_id == id && !job.cancel_pending && !job.cancel_requested)
            else {
                return Ok(true);
            };
            let job_id = job.job_id.clone();
            change(|a| {
                if let Some(job) = &mut a.scrapling_extraction {
                    job.cancel_pending = true;
                }
            });
            draw();
            let result = request(
                "POST",
                &format!("{SCRAPLING}/extractions/{job_id}/cancel"),
                None,
            )
            .await
            .and_then(|v| {
                if v["job_id"] == job_id && v["cancel_requested"] == true {
                    Ok(())
                } else {
                    Err(fail(
                        "The engine did not acknowledge extraction cancellation.",
                    ))
                }
            });
            if alive() {
                change(|a| {
                    if let Some(job) = a
                        .scrapling_extraction
                        .as_mut()
                        .filter(|job| job.job_id == job_id)
                    {
                        job.cancel_pending = false;
                        job.cancel_requested = result.is_ok();
                    }
                });
            }
            result?;
        }
        "workflow-refresh" => load_workflows().await,
        "workflow-retain" => change(|a| {
            a.parity_form["workflow_retain_results"] =
                json!(a.parity_form["workflow_retain_results"] != true);
        }),
        "workflow-save" => {
            if a.parity_form["workflow_retain_results"] != true {
                return Err(fail(
                    "Enable result retention before saving a background extraction workflow.",
                ));
            }
            let (profile, origin, selector) = target(a, "workflow", false)?;
            let name = s(&a.parity_form, "workflow_name").trim();
            if name.is_empty() || name.len() > 120 {
                return Err(fail("Enter a workflow name of 1 to 120 bytes."));
            }
            let definition = json!({"schema_version":1,"mode":"extract","id":local_id(),"name":name,"revision":1,"retain_results":true,"profile_ids":[profile],"origins":[origin],"steps":[{"origin":origin,"selector":selector}]});
            request("POST", WORKFLOWS, Some(definition)).await?;
            load_workflows().await;
        }
        "workflow-run" => {
            let path = workflow_path(WORKFLOWS, id, "run")?;
            let definition = a
                .workflow_defs
                .as_ref()
                .ok()
                .and_then(Value::as_array)
                .and_then(|defs| defs.iter().find(|d| d["id"] == id))
                .ok_or_else(|| fail("Refresh saved workflows before running one."))?;
            if definition["mode"] == "extract" && definition["retain_results"] != true {
                return Err(fail(
                    "This workflow does not retain results. Use the CLI foreground command or save a revision with result retention before starting it here.",
                ));
            }
            let mut body = json!({"background":definition["mode"] == "extract"});
            if definition["mode"] != "extract" {
                let target = s(&a.parity_form, "workflow_profile");
                if target.is_empty() {
                    return Err(fail("Choose a profile to run this QA workflow."));
                }
                body["profile_ids"] = json!([target]);
            }
            change(|a| a.workflow_result = Value::Null);
            let result = request("POST", &path, Some(body)).await?;
            load_runs().await;
            if result["outcome"].is_string() && result["run_id"].is_null() && alive() {
                change(|a| a.workflow_result = result);
            }
        }
        "workflow-cancel" => {
            let path = workflow_path(RUNS, id, "cancel")?;
            let result = request("POST", &path, None).await;
            load_runs().await;
            result?;
        }
        "workflow-export" => {
            let run = a
                .workflow_runs
                .as_ref()
                .ok()
                .and_then(Value::as_array)
                .and_then(|runs| runs.iter().find(|run| run["run_id"] == id))
                .or_else(|| (a.workflow_result["run_id"] == id).then_some(&a.workflow_result))
                .ok_or_else(|| fail("Refresh workflow history before exporting a result."))?;
            let encoded = workflow_artifact_json(run)
                .map_err(fail)?
                .ok_or_else(|| fail("This run has no retained extraction results."))?;
            download(
                &format!("workflow-{}-results.json", filename(id)),
                &encoded,
                "application/json",
            )?;
        }
        "identity-regenerate" => {
            let Some(ed) = a.editor.as_ref().filter(|ed| {
                s(&ed.base, "id") == id
                    && ed.base["_new"] != true
                    && camoufox_profile(&ed.base, a.default_engine())
                    && !mobile_profile(&ed.draft)
                    && ed.editable()
            }) else {
                return Err(fail("Open a compatible saved Camoufox profile first."));
            };
            if ed.base["status"] == "running" {
                return Err(fail("Stop this profile before regenerating its identity."));
            }
            confirm(
                "identity-regenerate",
                vec![id.to_owned()],
                "Regenerate identity",
                "Future browser launches will use a new Camoufox identity.",
                "Regenerate identity",
            );
        }
        _ => return Ok(false),
    }
    Ok(true)
}
