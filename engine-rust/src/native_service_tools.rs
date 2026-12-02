use crate::cli::profile_commands::Outcome;
use serde_json::{Map, Value};
use std::io;

pub(super) fn fleet_service(args: &Map<String, Value>) -> io::Result<Outcome> {
    let action = crate::browser::workflows::fleet_action(
        args.get("fleet_command")
            .and_then(Value::as_str)
            .unwrap_or(""),
        args.get("action").and_then(Value::as_str),
    )?;
    let (payload, exit) = service_tool(
        "fleet_sync",
        serde_json::json!({"profile_ids":args.get("profile_ids"),"action":action,"url":args.get("url")}),
    )?;
    Ok(Outcome { payload, exit })
}

pub(super) fn service_tool(name: &str, arguments: Value) -> io::Result<(Value, i32)> {
    let endpoint =
        std::env::var("NUMERA_API_URL").unwrap_or_else(|_| "http://127.0.0.1:8787".into());
    let token = std::env::var("NUMERA_API_TOKEN").ok();
    let bridge = crate::mcp_bridge::Bridge::new(&endpoint, token.as_deref(), false)?;
    let request = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params": {
        "name":name,"arguments":arguments
    }});
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let response = runtime
        .block_on(bridge.request(&request))?
        .ok_or_else(|| io::Error::other("Service response is missing"))?;
    if response["id"] != 1 {
        return Err(io::Error::other("Service response ID does not match"));
    }
    let result = &response["result"];
    let payload = &result["structuredContent"];
    if payload.is_null() {
        return Err(io::Error::other(
            "The running service did not return a structured result",
        ));
    }
    let exit = result["_meta"]["exitCode"]
        .as_i64()
        .and_then(|code| i32::try_from(code).ok())
        .unwrap_or_else(|| i32::from(result["isError"] == true));
    Ok((payload.clone(), exit))
}
