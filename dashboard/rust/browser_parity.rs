use super::*;
use crate::release_controls::profile_path;

const SCRAPLING: &str = "/api/integrations/scrapling";
const WORKFLOWS: &str = "/api/workflows";
const RUNS: &str = "/api/workflows/runs";

#[path = "browser_parity_results.rs"]
mod results;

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
        change(|a| {
            if let Ok(rows) = &runs {
                a.workflow_results.retain(|id, _| {
                    rows.as_array()
                        .is_some_and(|runs| runs.iter().any(|run| run["run_id"] == id.as_str()))
                });
            }
            a.workflow_runs = runs;
        });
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
    let (origin, selector) = query(f, prefix)?;
    Ok((id, origin, selector))
}

fn query<'a>(f: &'a Value, prefix: &str) -> Result<(String, &'a str), ApiError> {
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
    Ok((url.origin().ascii_serialization(), selector))
}

fn extraction_body(a: &App, job_id: &str) -> Result<Value, ApiError> {
    let f = &a.parity_form;
    let mode = match s(f, "extract_mode") {
        "" | "owned_html" => "owned_html",
        "isolated_http" => "isolated_http",
        "cdp_attach" => "cdp_attach",
        _ => return Err(fail("Choose a supported extraction mode.")),
    };
    let (origin, selector) = query(f, "extract")?;
    let mut body = json!({"schema_version":1,"job_id":job_id,"origin":origin,"selectors":[selector],"mode":mode,
        "extract_links":f["extract_links"] == true,"adaptive":f["extract_adaptive"] == true});
    if mode == "isolated_http" {
        let raw = s(f, "extract_url").trim();
        let url = url::Url::parse(raw)
            .map_err(|_| fail("Enter the authorized HTTP or HTTPS page URL."))?;
        if raw.len() > 2048
            || url.origin().ascii_serialization() != origin
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(fail(
                "Enter a URL at the authorized origin, without credentials or a fragment.",
            ));
        }
        body["url"] = json!(url.as_str());
    } else {
        let (profile, _, _) = target(a, "extract", true)?;
        body["profile_id"] = json!(profile);
        let page = s(f, "extract_page");
        if !page.is_empty() {
            let selected = a
                .owned_page(profile, page)
                .ok_or_else(|| fail("Refresh pages and select an available page."))?;
            if selected["origin"] != origin {
                return Err(fail(
                    "The selected page does not match the authorized origin.",
                ));
            }
            body["page_ref"] = json!(page);
        }
        if mode == "cdp_attach" {
            if !a.chromium_profile(profile) {
                return Err(fail("cdp_attach is Chromium-only."));
            }
            if !a
                .scrapling
                .as_ref()
                .is_ok_and(|status| status["capabilities"]["cdp_attach_runtime_ready"] == true)
            {
                return Err(fail(
                    "The active Scrapling runtime does not support cdp_attach.",
                ));
            }
            body["new_context"] = json!(f["extract_new_context"] == true);
        }
    }
    Ok(body)
}

async fn load_pages(profile: &str) -> Result<(), ApiError> {
    let path =
        profile_path(profile, "/pages").ok_or_else(|| fail("Choose a valid running profile."))?;
    let pages = request("GET", &path, None)
        .await
        .and_then(|response| {
            let generation = response["session_generation"]
                .as_u64()
                .ok_or_else(|| fail("The engine did not return a page session generation."))?;
            let pages = response["pages"]
                .as_array()
                .ok_or_else(|| fail("The engine did not return owned pages."))?;
            if response["profile_id"] != profile
                || pages.len() > 512
                || pages.iter().any(|page| {
                    page["profile_id"] != profile
                        || page["session_generation"] != generation
                        || s(page, "page_ref").is_empty()
                        || !page["origin"].is_string()
                })
            {
                return Err(fail(
                    "The engine returned pages for a different profile or session.",
                ));
            }
            Ok(pages.clone())
        })
        .map_err(|error| error.message);
    if alive() {
        change(|a| {
            a.owned_pages.insert(profile.into(), pages);
        });
    }
    Ok(())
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
        "parity-pages" => load_pages(id).await?,
        "scrapling-toggle" => {
            if matches!(
                id,
                "extract_links" | "extract_adaptive" | "extract_new_context"
            ) {
                change(|a| a.parity_form[id] = json!(a.parity_form[id] != true));
            }
        }
        "scrapling-refresh" => load_scrapling().await,
        "scrapling-apply" => {
            let repair = a
                .scrapling
                .as_ref()
                .is_ok_and(|status| matches!(s(status, "health"), "missing" | "broken"));
            confirm(
                "scrapling-apply",
                vec![],
                if repair {
                    "Repair Scrapling"
                } else {
                    "Update Scrapling"
                },
                "The engine will recheck the reviewed runtime and verify its download before activating it.",
                if repair {
                    "Repair runtime"
                } else {
                    "Update now"
                },
            );
        }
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
            let job_id = extraction_id()?;
            let body = extraction_body(a, &job_id)?;
            change(|a| {
                a.scrapling_preview = Ok(Value::Null);
                a.scrapling_extraction = Some(ScraplingExtraction {
                    job_id: job_id.clone(),
                    cancel_pending: false,
                    cancel_requested: false,
                });
            });
            draw();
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
                .map_err(|e| {
                    if e.kind.is_empty() {
                        e.message
                    } else {
                        format!("{}: {}", e.kind, e.message)
                    }
                });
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
            if definition["mode"] == "extract" {
                let mut bindings = serde_json::Map::new();
                for profile in strings(&definition["profile_ids"]) {
                    let key = workflow_page_key(id, &profile);
                    if key.is_empty() {
                        continue;
                    }
                    let page = s(&a.parity_form, &key);
                    if !page.is_empty() {
                        a.owned_page(&profile, page)
                            .ok_or_else(|| fail("Refresh pages and select an available page."))?;
                        bindings.insert(profile, json!(page));
                    }
                }
                if !bindings.is_empty() {
                    body["page_bindings"] = Value::Object(bindings);
                }
            } else {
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
        "workflow-results" => results::load(id).await?,
        "workflow-export-json" => results::export(id, "json").await?,
        "workflow-export-csv" => results::export(id, "csv").await?,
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
