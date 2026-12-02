use crate::{
    browser::{
        automation::{Automation, PageAction, invalid},
        workflows::{self, WorkflowOutcome, Workflows, product::ProductStore},
    },
    cli::{application::Application, profile_commands::Outcome, reflection},
    storage::repo::RepoError,
};
use serde_json::{Map, Value, json};
use std::io;

pub(super) fn run(
    service: &Application<'_>,
    args: &Map<String, Value>,
    now: f64,
    cancelled: impl FnMut() -> bool,
) -> Result<Outcome, RepoError> {
    let text = |key| args.get(key).and_then(Value::as_str);
    let need = |key| {
        text(key)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| invalid(&format!("Provide {key}")))
    };
    let ids = || {
        args.get("profile_ids")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid("Provide profile IDs"))?
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| invalid("Profile IDs must be text"))
            })
            .collect::<io::Result<Vec<_>>>()
    };
    let store = Workflows(service.root);
    let automation = Automation {
        repo: service.repo,
        sessions: service.sessions,
        runtime: service.browser,
    };
    let result = (|| -> Result<Value, RepoError> {
        Ok(match need("command")? {
            "support" => crate::support_info::document(),
            "pages" => automation.list_pages(need("profile_id")?)?,
            "page" => automation.run(
                need("profile")?,
                &PageAction::parse(need("page_command")?, args)?,
                now,
            )?,
            "workflow" => {
                let product = ProductStore(service.root);
                match need("workflow_command")? {
                    "list" => json!({"workflows":store.list_all()?}),
                    "save" => {
                        let input = need("workflow")?;
                        if input.len() > 128 * 1024 {
                            return Err(invalid("Workflow document exceeds 128 KiB").into());
                        }
                        store.save_definition(
                            serde_json::from_str(input)
                                .map_err(|_| invalid("Provide a valid workflow JSON object"))?,
                        )?
                    }
                    "delete" => {
                        let id = need("id")?;
                        store.delete(id)?;
                        json!({"deleted":true,"id":id})
                    }
                    "runs" => json!({"runs":product.runs()?}),
                    "results" => product.retained(need("run_id")?, now)?,
                    "export" => product.export_retained(need("run_id")?, need("format")?, now)?,
                    "cancel" => serde_json::to_value(product.cancel(need("run_id")?)?)
                        .map_err(io::Error::other)?,
                    "run" => {
                        let id = need("id")?;
                        let bindings = workflows::page_bindings(args.get("page_bindings"))?;
                        match product.load(id) {
                            Ok(definition) => {
                                let selection =
                                    if args.get("profile_ids").is_some_and(Value::is_array) {
                                        ids()?
                                    } else {
                                        vec![]
                                    };
                                let selection = definition.profiles(&selection)?;
                                if bindings.keys().any(|profile| !selection.contains(profile)) {
                                    return Err(invalid(
                                        "Page bindings must reference selected profiles",
                                    )
                                    .into());
                                }
                                let run = product.begin(&definition, now)?;
                                serde_json::to_value(product.execute(
                                    &automation,
                                    &definition,
                                    &selection,
                                    &bindings,
                                    run,
                                    cancelled,
                                )?)
                                .map_err(io::Error::other)?
                            }
                            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                                if !bindings.is_empty() {
                                    return Err(invalid(
                                        "Page bindings apply only to extraction workflows",
                                    )
                                    .into());
                                }
                                serde_json::to_value(workflows::run(
                                    &automation,
                                    &store.admit_qa(id)?,
                                    &ids()?,
                                    now,
                                    cancelled,
                                )?)
                                .map_err(io::Error::other)?
                            }
                            Err(error) => return Err(error.into()),
                        }
                    }
                    _ => return Err(invalid("Unknown workflow command").into()),
                }
            }
            "scrapling" | "extract" => {
                crate::integrations::scrapling_command(service.root, &automation, args, cancelled)?
            }
            "engines" => {
                serde_json::to_value(crate::browser::providers::numera_core_v2::describe_status())
                    .map_err(io::Error::other)?
            }
            "fleet" => workflows::fleet(
                &automation,
                &ids()?,
                workflows::fleet_action(need("fleet_command")?, text("action"))?,
                text("url"),
                now,
                cancelled,
            )?,
            "profile" => workflows::profile_ip_check(service.repo, need("id")?, now)?,
            "profiles" => match need("profiles_command")? {
                "capabilities" => crate::browser::profile_inspection::capabilities(
                    service.repo,
                    need("id")?,
                    now,
                )?,
                "identity" => crate::browser::profile_inspection::identity(
                    service.repo,
                    service.host,
                    need("id")?,
                    now,
                    need("identity_command")? == "regenerate",
                )?,
                _ => return Err(invalid("Unknown profile inspection command").into()),
            },
            "update" => match text("update_command").unwrap_or("") {
                "check" => crate::http::update_routes::cli_check(text("channel").unwrap_or("all"))?,
                "config" => {
                    let current = crate::http::update_routes::preferences(service.root, None)
                        .map_err(|error| RepoError::Message(error.to_string()))?;
                    let parse_bool =
                        |key: &str, default: bool| match args.get(key).and_then(Value::as_str) {
                            Some("true") => true,
                            Some("false") => false,
                            _ => default,
                        };
                    let next = crate::http::update_routes::UpdatePreferences {
                        app_auto_update: parse_bool("app_auto_update", current.app_auto_update),
                        browser_core_auto_update: parse_bool(
                            "browser_core_auto_update",
                            current.browser_core_auto_update,
                        ),
                        clean_old_versions_on_update: parse_bool(
                            "clean_old_versions_on_update",
                            current.clean_old_versions_on_update,
                        ),
                    };
                    let changed = next != current;
                    let saved = if changed {
                        crate::http::update_routes::preferences(service.root, Some(next))
                            .map_err(|error| RepoError::Message(error.to_string()))?
                    } else {
                        current
                    };
                    json!({
                        "ok": true,
                        "app_auto_update": saved.app_auto_update,
                        "browser_core_auto_update": saved.browser_core_auto_update,
                        "clean_old_versions_on_update": saved.clean_old_versions_on_update,
                    })
                }
                "apply" => {
                    let Some(offer) = text("offer_id") else {
                        return Err(invalid("Signed update activation requires the desktop updater bridge, a reviewed --offer-id and explicit approval").into());
                    };
                    let (status, mut result) = crate::http::update_routes::cli_apply(
                        service.root,
                        text("channel").unwrap_or("all"),
                        offer,
                    )?;
                    if !result.is_object() {
                        return Err(io::Error::other("Invalid desktop updater response").into());
                    }
                    result["ok"] = (status.is_success() && result["ok"] != false).into();
                    result
                }
                _ => return Err(invalid("Unknown update subcommand").into()),
            },
            "capabilities" => {
                json!({"tools":reflection::tools(),"http_endpoint":"/api/mcp","http_tools":reflection::tools().into_iter().filter_map(|tool| tool["name"].as_str().filter(|name| crate::mcp_http::http_tool(name)).map(str::to_owned)).collect::<Vec<_>>() })
            }
            _ => return Err(invalid("Unknown QA command").into()),
        })
    })();
    Ok(match result {
        Ok(value) => Outcome {
            exit: match (
                text("command"),
                text("workflow_command"),
                text("update_command"),
            ) {
                (Some("workflow"), Some("run"), _) | (Some("fleet"), _, _) => {
                    serde_json::from_value::<WorkflowOutcome>(value["outcome"].clone())
                        .map_or(4, WorkflowOutcome::exit_code)
                }
                (Some("update"), _, Some("check")) => {
                    i32::from(value["checked"] != true || value["state"] == "incompatible")
                }
                (Some("update"), _, Some("apply")) => i32::from(value["ok"] != true),
                (Some("scrapling"), _, Some("apply"))
                    if text("scrapling_command") == Some("update") =>
                {
                    if value["progress"] == "cancelled" {
                        130
                    } else {
                        i32::from(value["progress"] != "current" || value["available"] != true)
                    }
                }
                (Some("extract"), _, _) | (Some("scrapling"), _, _)
                    if text("command") == Some("extract")
                        || text("scrapling_command") == Some("extract") =>
                {
                    match value["status"].as_str() {
                        Some("succeeded") => 0,
                        Some("cancelled") => 130,
                        Some("outcome_unknown") => 4,
                        _ => 1,
                    }
                }
                _ => 0,
            },
            payload: value,
        },
        Err(RepoError::Io(error))
            if matches!(text("workflow_command"), Some("results" | "export"))
                && crate::browser::workflows::product::result_error_code(&error).is_some() =>
        {
            Outcome {
                exit: 1,
                payload: json!({"ok":false,"code":crate::browser::workflows::product::result_error_code(&error),"error":error.to_string()}),
            }
        }
        Err(error) => Outcome {
            exit: 1,
            payload: json!({"ok":false,"error":error.to_string(),"hint":"Check the command help, profile ID, and local fixture. Use the running service for persistent windows."}),
        },
    })
}
