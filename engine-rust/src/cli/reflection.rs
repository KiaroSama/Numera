use super::{Integer, registry};
use clap::{Arg, ArgAction, ArgMatches, Command};
use serde_json::{Map, Value, json};
use std::{any::TypeId, io};

fn managed(arg: &Arg) -> bool {
    matches!(arg.get_id().as_str(), "json" | "help")
}
fn multiple(arg: &Arg) -> bool {
    matches!(arg.get_action(), ArgAction::Append)
        || arg
            .get_num_args()
            .is_some_and(|range| range.max_values() > 1)
}
fn scalar(arg: &Arg) -> &'static str {
    let kind = arg.get_value_parser().type_id();
    if kind == TypeId::of::<Integer>() {
        "integer"
    } else if kind == TypeId::of::<f64>() {
        "number"
    } else {
        "string"
    }
}
pub(crate) fn strict_tool(name: &str) -> bool {
    matches!(name, "extract" | "list_pages" | "get_support_info")
        || name.starts_with("page_")
        || name.starts_with("workflow_")
        || name.starts_with("scrapling_")
        || matches!(
            name,
            "engine_providers"
                | "profile_capabilities"
                | "profile_effective_identity"
                | "regenerate_profile_identity"
        )
        || matches!(
            name,
            "profile_ip_check"
                | "fleet_start"
                | "fleet_stop"
                | "fleet_sync"
                | "capabilities"
                | "cookies_export"
        )
}
fn schema(command: &Command, tool: &str) -> Value {
    let mut properties = Map::new();
    let mut required = Vec::new();
    for arg in command.get_arguments().filter(|arg| !managed(arg)) {
        let name = arg.get_id().as_str();
        let mut property = if matches!(arg.get_action(), ArgAction::SetTrue | ArgAction::SetFalse) {
            json!({"type":"boolean"})
        } else if multiple(arg) {
            json!({"type":"array", "items":{"type":"string"}})
        } else {
            json!({"type":scalar(arg)})
        };
        if arg.is_required_set() && ((!multiple(arg) && arg.is_positional()) || strict_tool(tool)) {
            required.push(name);
        }
        if tool == "workflow_save" && name == "workflow" {
            property = json!({"type":"object","additionalProperties":false,"required":["id","name","steps"],"properties":{
                "id":{"type":"string","description":"Portable lowercase workflow slug"},
                "name":{"type":"string","description":"Workflow label"},
                "mode":{"type":"string","enum":["qa","extract"],"default":"qa"},
                "schema_version":{"type":"integer","const":1},
                "revision":{"type":"integer","minimum":1},
                "retain_results":{"type":"boolean","default":false,"description":"Retain bounded selected results for 24 hours; required for background HTTP runs. Raw HTML is never stored."},
                "profile_ids":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":4,"uniqueItems":true},
                "origins":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":16},
                "steps":{"type":"array","minItems":1,"maxItems":16,"items":{"oneOf":[
                    {"type":"object","additionalProperties":false,"required":["action"],"properties":{
                        "action":{"enum":["navigate","click","fill","wait_ms","wait_selector","snapshot","screenshot"],"description":"QA step; navigate must be first"},
                        "target":{"type":["string","null"],"description":"Loopback URL or selector, depending on action"},
                        "value":{"type":["string","integer","null"],"description":"Text to fill or wait duration in milliseconds"}
                    }},
                    {"type":"object","additionalProperties":false,"required":["origin","selector"],"properties":{"origin":{"type":"string"},"selector":{"type":"string","maxLength":512}}}
                ]}}
            }});
        }
        if tool == "page_wait" && matches!(name, "ms" | "timeout_ms") {
            property["minimum"] = 1.into();
            property["maximum"] = 10000.into();
        }
        if strict_tool(tool) && name == "detach" {
            property["description"] =
                "Use a local stdio MCP job; the HTTP transport runs these tools inline".into();
        }
        if tool == "workflow_run" && name == "page_bindings" {
            property =
                json!({"type":"object","maxProperties":4,"additionalProperties":{"type":"string"}});
        }
        if name == "profile_ids" {
            property["minItems"] = 1.into();
            property["maxItems"] = 4.into();
            property["uniqueItems"] = true.into();
        }
        if !matches!(arg.get_action(), ArgAction::SetTrue | ArgAction::SetFalse)
            && let Some(values) = arg.get_value_parser().possible_values()
        {
            let values: Vec<_> = values.map(|value| value.get_name().to_owned()).collect();
            if !values.is_empty() {
                property["enum"] = json!(values);
            }
        }
        if !(strict_tool(tool) && name == "detach")
            && let Some(help) = arg
                .get_help()
                .map(ToString::to_string)
                .filter(|s| !s.is_empty())
        {
            property["description"] = help.into();
        }
        properties.insert(name.into(), property);
    }
    if !strict_tool(tool) {
        properties.insert(
            "detach".into(),
            json!({"type":"boolean", "description":"Run in the background and return a job handle instead of the result. Use it for anything that opens a browser, then poll with jobs_show."}),
        );
    }
    let mut schema = json!({"type":"object", "properties":properties, "required":required});
    if strict_tool(tool) {
        schema["additionalProperties"] = false.into();
        if tool == "page_wait" {
            schema["oneOf"] = json!([{"required":["selector"]},{"required":["ms"]}]);
        }
    }
    schema
}
fn walk<'a>(command: &'a Command, path: Vec<String>, output: &mut Vec<(Vec<String>, &'a Command)>) {
    if !command.has_subcommands() || path == ["engines"] {
        if !path.is_empty() && path != ["serve"] && path != ["mcp"] {
            output.push((path.clone(), command));
        }
        if !command.has_subcommands() {
            return;
        }
    }
    for child in command.get_subcommands() {
        let mut path = path.clone();
        path.push(child.get_name().into());
        walk(child, path, output);
    }
}

fn tool_name(path: &[String]) -> String {
    if path == ["pages", "list"] {
        "list_pages".into()
    } else if path == ["support"] {
        "get_support_info".into()
    } else if path == ["engines", "status"] {
        "engine_providers".into()
    } else if path == ["profiles", "capabilities"] {
        "profile_capabilities".into()
    } else if path == ["profiles", "identity", "show"] {
        "profile_effective_identity".into()
    } else if path == ["profiles", "identity", "regenerate"] {
        "regenerate_profile_identity".into()
    } else {
        path.join("_").replace('-', "_")
    }
}

/// Derived from the same native parser, never a second hand-maintained tool list.
pub fn tools() -> Vec<Value> {
    let mut command = registry();
    command.build();
    let mut leaves = Vec::new();
    walk(&command, Vec::new(), &mut leaves);
    leaves.into_iter().map(|(path, command)| {
        let name = tool_name(&path);
        json!({"name":name, "description":command.get_about().map(ToString::to_string).unwrap_or_else(|| format!("numera {}", path.join(" "))), "inputSchema":schema(command, &name)})
    }).collect()
}

pub fn argv(name: &str, arguments: &Map<String, Value>) -> io::Result<Vec<String>> {
    argv_with_path(name, arguments).map(|(_, argv)| argv)
}

pub(crate) fn argv_with_path(
    name: &str,
    arguments: &Map<String, Value>,
) -> io::Result<(Vec<String>, Vec<String>)> {
    let mut command = registry();
    command.build();
    let mut leaves = Vec::new();
    walk(&command, Vec::new(), &mut leaves);
    let (path, command) = leaves
        .into_iter()
        .find(|(path, _)| tool_name(path) == name)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no such tool '{name}'")))?;
    if strict_tool(name)
        && arguments.keys().any(|key| {
            !command
                .get_arguments()
                .any(|arg| !managed(arg) && arg.get_id().as_str() == key.as_str())
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Unexpected tool parameter; check tools/list for the input schema",
        ));
    }
    let mut positional = Vec::new();
    let mut flags = Vec::new();
    for arg in command.get_arguments().filter(|arg| !managed(arg)) {
        let Some(value) = arguments
            .get(arg.get_id().as_str())
            .filter(|v| !v.is_null())
        else {
            continue;
        };
        if name == "workflow_run" && arg.get_id() == "page_bindings" {
            if !value.is_object() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Page bindings must be a map",
                ));
            }
            let bindings = crate::browser::workflows::page_bindings(Some(value))?;
            flags.extend(
                bindings
                    .into_iter()
                    .map(|(profile, page)| format!("--page-binding={profile}={page}")),
            );
            continue;
        }
        if strict_tool(name) {
            let key = arg.get_id().as_str();
            let valid = if matches!(arg.get_action(), ArgAction::SetTrue | ArgAction::SetFalse) {
                value.is_boolean()
            } else if multiple(arg) {
                value
                    .as_array()
                    .is_some_and(|values| values.iter().all(Value::is_string))
            } else if key == "workflow" && name == "workflow_save" {
                value.is_object()
            } else if scalar(arg) == "integer" {
                value.is_i64() || value.is_u64()
            } else {
                value
                    .as_str()
                    .is_some_and(|text| !arg.is_positional() || !text.starts_with('-'))
            };
            if !valid {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("Invalid {key}; check the tool's input schema"),
                ));
            }
        }
        let text = |value: &Value| match value {
            Value::Object(_) if name == "workflow_save" => value.to_string(),
            Value::Array(_) | Value::Object(_) => crate::validation::repr(value),
            _ => crate::conversion::value_text(value),
        };
        if arg.is_positional() {
            if let Some(values) = value.as_array() {
                positional.extend(values.iter().map(text));
            } else {
                positional.push(text(value));
            }
        } else if let Some(long) = arg.get_long() {
            let flag = format!("--{long}");
            if matches!(arg.get_action(), ArgAction::SetTrue | ArgAction::SetFalse) {
                if crate::conversion::truth(value) {
                    flags.push(flag);
                }
            } else if let Some(values) = value.as_array() {
                for value in values {
                    if strict_tool(name) {
                        flags.push(format!("{flag}={}", text(value)));
                    } else {
                        flags.extend([flag.clone(), text(value)]);
                    }
                }
            } else if strict_tool(name) {
                flags.push(format!("{flag}={}", text(value)));
            } else {
                flags.extend([flag, text(value)]);
            }
        }
    }
    if command.get_arguments().all(|arg| arg.get_id() != "detach")
        && arguments
            .get("detach")
            .is_some_and(crate::conversion::truth)
    {
        flags.insert(0, "--detach".into());
    }
    let argv = path
        .iter()
        .cloned()
        .chain(positional)
        .chain(flags)
        .chain(["--json".into()])
        .collect();
    Ok((path, argv))
}

/// Keep the root vault credential separate from a command's proxy credential.
/// The public pool tool still calls its replacement field `password`.
pub(crate) fn invocation_values(command: &Command, matches: &ArgMatches) -> Value {
    let mut parsed = values(command, matches);
    if parsed["command"] == "pool" && parsed["pool_command"] == "edit" {
        parsed["master_password"] = matches
            .get_one::<String>("password")
            .map_or(Value::Null, |password| password.clone().into());
    }
    parsed
}

/// Canonical parse view for source comparison and individual command dispatch.
pub fn values(command: &Command, matches: &ArgMatches) -> Value {
    let mut object = Map::new();
    for arg in command
        .get_arguments()
        .filter(|arg| !matches!(arg.get_id().as_str(), "help" | "version"))
    {
        let id = arg.get_id().as_str();
        let value = if matches!(arg.get_action(), ArgAction::SetTrue | ArgAction::SetFalse) {
            json!(matches.get_flag(id))
        } else if scalar(arg) == "integer" {
            matches
                .get_one::<Integer>(id)
                .and_then(|v| serde_json::from_str(&v.0).ok())
                .unwrap_or(Value::Null)
        } else if scalar(arg) == "number" {
            matches.get_one::<f64>(id).map_or(Value::Null, |v| {
                if matches.value_source(id) == Some(clap::parser::ValueSource::DefaultValue)
                    && let Some(default) = arg.get_default_values().first().and_then(|v| v.to_str())
                    && let Ok(value) = serde_json::from_str::<Value>(default)
                {
                    value
                } else {
                    json!(v)
                }
            })
        } else if multiple(arg) {
            matches.get_many::<String>(id).map_or_else(
                || {
                    if arg.is_positional() {
                        json!([])
                    } else {
                        Value::Null
                    }
                },
                |v| json!(v.collect::<Vec<_>>()),
            )
        } else {
            matches
                .get_one::<String>(id)
                .map_or(Value::Null, |v| json!(v))
        };
        object.insert(id.into(), value);
    }
    if let Some((name, child_matches)) = matches.subcommand()
        && let Some(child) = command.find_subcommand(name)
    {
        let dest = if command.get_name() == "numera" {
            "command".into()
        } else {
            format!("{}_command", command.get_name())
        };
        object.insert(dest, name.into());
        if let Value::Object(child) = values(child, child_matches) {
            object.extend(child);
        }
    }
    Value::Object(object)
}
