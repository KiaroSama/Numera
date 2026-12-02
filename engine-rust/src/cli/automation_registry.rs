use super::definitions::*;
use crate::browser::automation::ACTIONS;
use clap::Command;

pub(super) fn commands() -> Vec<Command> {
    let descriptions = [
        "Open a loopback fixture in the profile's QA tab",
        "Click a selector in the QA tab",
        "Fill an input in the QA tab",
        "Return an accessibility snapshot",
        "Return recent console messages",
        "Return recent local request URLs and status codes",
        "Evaluate JavaScript in the loopback QA tab",
        "Return a PNG screenshot as base64",
        "Wait for a visible element or a bounded duration",
    ];
    let pages = ACTIONS
        .into_iter()
        .zip(descriptions)
        .map(|(name, description)| {
            let mut command = leaf(name, description)
                .arg(option("profile", "profile", "ID of the owned browser profile").required(true))
                .arg(
                    option(
                        "url",
                        "url",
                        "Loopback fixture URL with an explicit port; reuse the QA tab if omitted",
                    )
                    .required(name == "navigate"),
                )
                .arg(whole(
                    "timeout_ms",
                    "timeout-ms",
                    "Action deadline in milliseconds (1-10000, default 3000)",
                ));
            if matches!(name, "click" | "fill" | "wait") {
                command = command.arg(
                    option(
                        "selector",
                        "selector",
                        "Playwright selector for the target element",
                    )
                    .required(name != "wait"),
                );
            }
            match name {
                "fill" => command.arg(
                    option(
                        "value",
                        "value",
                        "Text to enter; an empty string clears the field",
                    )
                    .required(true),
                ),
                "eval" => command.arg(
                    option(
                        "expression",
                        "expression",
                        "JavaScript to evaluate in the loopback QA tab",
                    )
                    .required(true),
                ),
                "wait" => command.arg(
                    whole(
                        "ms",
                        "ms",
                        "Duration in milliseconds; omit when waiting for a selector",
                    )
                    .conflicts_with("selector")
                    .required_unless_present("selector"),
                ),
                _ => command,
            }
        })
        .collect();
    vec![
        extract_command(),
        leaf("support", "Show project links and donation addresses").visible_alias("donate"),
        group("pages", "List pages owned by a running profile", vec![
            leaf("list", "List owned pages").arg(positional("profile_id", "Profile ID")),
        ]),
        group("page", "Inspect or interact with a local QA fixture", pages)
            .after_help("Use only a trusted local test fixture and a dedicated QA profile. A standalone action needs a URL; service sessions can reuse the QA tab.\nExample: numera-engine page snapshot --profile qa --url http://127.0.0.1:8080/form --json"),
        group("workflow", "Save and run QA or scoped extraction workflows", vec![
            leaf("list", "List saved workflows"),
            leaf("save", "Save a versioned extraction or local QA workflow").arg(option("workflow", "workflow", "Workflow definition as a JSON object").required(true)),
            leaf("delete", "Delete a saved QA or extraction workflow without removing run history").arg(positional("id", "Workflow slug")),
            leaf("run", "Run a saved workflow and return a report for each profile")
                .arg(positional("id", "Workflow slug")).arg(repeated("profile_ids", "profile", "Profile ID; repeat up to four times. Required for QA."))
                .arg(repeated("page_bindings", "page-binding", "Bind a profile to an owned page: profile=page_ref"))
                .after_help("Exit codes: 0 succeeded, 1 failed, 3 partial, 4 outcome unknown, 130 cancelled."),
            leaf("runs", "List saved extraction workflow runs"),
            leaf("results", "Read retained extraction results").arg(positional("run_id", "Run identifier")),
            leaf("export", "Export retained extraction results").arg(positional("run_id", "Run identifier"))
                .arg(option("format", "format", "Export format").value_parser(["json", "csv"]).required(true)),
            leaf("cancel", "Request cancellation of an extraction workflow run").arg(positional("run_id", "Run identifier")),
        ]).after_help("Example: numera-engine workflow run smoke --profile qa --json"),
        group("scrapling", "Optional Scrapling extraction and independent updates", vec![
            leaf("status", "Show Scrapling availability and update state"),
            extract_command(),
            group("update", "Check and activate the independent Scrapling runtime", vec![
                leaf("check", "Check upstream metadata without downloading or installing a runtime"),
                leaf("apply", "Install and test an isolated Scrapling runtime"),
                leaf("config", "Read or change automatic Scrapling updates")
                    .arg(option("auto_update", "auto-update", "Enable automatic updates (true or false)").value_parser(["true", "false"])),
            ]),
        ]),
        group("fleet", "Control owned QA windows through the running service", vec![
            leaf("start", "Start up to four owned QA profile windows")
                .arg(repeated("profile_ids", "profile", "Profile ID; repeat up to four times").required(true)),
            leaf("stop", "Stop up to four owned QA profile windows")
                .arg(repeated("profile_ids", "profile", "Profile ID; repeat up to four times").required(true)),
            leaf("sync", "Launch, stop, or navigate up to four profile windows")
                .arg(option("action", "action", "Action to apply to each profile").value_parser(["launch", "stop", "navigate"]).required(true))
                .arg(repeated("profile_ids", "profile", "Profile ID; repeat up to four times").required(true))
                .arg(option("url", "url", "Loopback fixture URL for navigation")),
        ]).after_help("Set NUMERA_API_URL and NUMERA_API_TOKEN for the running server.\nExample: numera-engine fleet sync --action launch --profile qa --json"),
        group("profile", "Inspect a single browser profile", vec![leaf("ip-check", "Check a profile's configured proxy exit and report local settings").arg(positional("id", "Profile ID"))]),
        group("profiles", "Inspect profile capabilities and effective identity", vec![
            leaf("capabilities", "Show the profile's effective backend capabilities").arg(positional("id", "Profile ID")),
            group("identity", "Read or regenerate a Camoufox identity", vec![
                leaf("show", "Show the stored Camoufox identity").arg(positional("id", "Profile ID")),
                leaf("regenerate", "Request a new identity on the next Camoufox launch").arg(positional("id", "Profile ID")),
            ]),
        ]),
        group("update", "Check, configure, or apply signed app and browser core updates", vec![
            leaf("check", "Check installed app and browser core versions and signed update availability")
                .arg(option("channel", "channel", "Update channel: app, browsers, or all").value_parser(["app", "browsers", "all"])),
            leaf("apply", "Request applying a verified signed update (requires desktop approval bridge)")
                .arg(option("channel", "channel", "Update channel: app, browsers, or all").value_parser(["app", "browsers", "all"]))
                .arg(option("offer_id", "offer-id", "Exact reviewed signed update offer identifier")),
            leaf("config", "Read or update automatic update and old-version cleanup preferences")
                .arg(option("app_auto_update", "app-auto-update", "Enable automatic app updates (true or false)").value_parser(["true", "false"]))
                .arg(option("browser_core_auto_update", "browser-core-auto-update", "Enable automatic browser core updates (true or false)").value_parser(["true", "false"]))
                .arg(option("clean_old_versions_on_update", "clean-old-versions", "Remove superseded runtime files after update (true or false)").value_parser(["true", "false"])),
        ]).after_help("Example: numera-engine update check --channel all --json"),
        leaf("capabilities", "List supported commands and their MCP input schemas"),
    ]
}

fn extract_command() -> Command {
    leaf(
        "extract",
        "Extract authorized HTML without sending browser credentials",
    )
    .arg(option(
        "profile_id",
        "profile",
        "Owned profile for a current-page snapshot",
    ))
    .arg(option("origin", "origin", "Authorized HTTP(S) origin").required(true))
    .arg(option("url", "url", "Same-origin URL for isolated HTTP"))
    .arg(option("mode", "mode", "Extraction mode").value_parser([
        "owned_html",
        "page_html",
        "page_snapshot",
        "isolated_http",
        "http_isolated",
        "cdp_attach",
    ]))
    .arg(option(
        "page_ref",
        "page-ref",
        "Opaque reference from pages list",
    ))
    .arg(option(
        "base_url",
        "base-url",
        "Optional same-origin base URL for links",
    ))
    .arg(flag(
        "new_context",
        "new-context",
        "Create a separate context for CDP attachment",
    ))
    .arg(flag(
        "extract_links",
        "extract-links",
        "Include bounded HTTP(S) links",
    ))
    .arg(flag(
        "adaptive",
        "adaptive",
        "Use adaptive selector matching",
    ))
    .arg(option(
        "selector",
        "selector",
        "Single CSS or XPath selector",
    ))
    .arg(repeated(
        "selectors",
        "select",
        "CSS or XPath selectors; repeat up to eight times",
    ))
    .arg(option(
        "job_id",
        "job-id",
        "Optional portable request identifier",
    ))
    .arg(whole(
        "schema_version",
        "schema-version",
        "Extraction protocol version",
    ))
    .arg(whole(
        "max_bytes",
        "max-bytes",
        "Maximum HTML snapshot bytes",
    ))
    .arg(whole(
        "deadline_ms",
        "deadline-ms",
        "Total deadline in milliseconds",
    ))
}

#[cfg(test)]
mod tests {
    use crate::cli::reflection;
    use serde_json::{Map, json};
    use std::io;
    #[test]
    fn page_and_workflow_are_reflected_with_required_parameters() -> io::Result<()> {
        let tools = reflection::tools();
        let find = |name| {
            tools
                .iter()
                .find(|tool| tool["name"].as_str() == Some(name))
        };
        let fill = find("page_fill").ok_or_else(|| io::Error::other("Missing page_fill"))?;
        assert_eq!(fill["inputSchema"]["additionalProperties"], false);
        assert!(
            fill["inputSchema"]["required"]
                .as_array()
                .is_some_and(|keys| ["profile", "selector", "value"]
                    .iter()
                    .all(|key| keys.contains(&json!(key))))
        );
        assert!(find("workflow_save").is_some());
        assert!(find("profile_ip_check").is_some());
        let argv = reflection::argv(
            "page_fill",
            &Map::from_iter([
                ("profile".into(), "qa".into()),
                ("selector".into(), "#input".into()),
                ("value".into(), "--json".into()),
            ]),
        )?;
        let matches = crate::cli::parse(std::iter::once("numera".to_owned()).chain(argv))
            .map_err(io::Error::other)?;
        let mut registry = crate::cli::registry();
        registry.build();
        assert_eq!(reflection::values(&registry, &matches)["value"], "--json");
        Ok(())
    }
}
