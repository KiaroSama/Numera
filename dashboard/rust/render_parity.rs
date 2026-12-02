use super::*;

#[path = "render_parity_controls.rs"]
mod controls;

fn action(key: &str, id: &str, label: &str, disabled: bool) -> String {
    button(key, id, label, "ps-btn ghost", disabled)
}

fn metadata(out: &mut String, data: &Value, fields: &[(&str, &str)]) {
    out.push_str("<dl>");
    for (key, label) in fields {
        let text = text(&data[*key]);
        let _ = write!(
            out,
            "<dt>{label}</dt><dd>{}</dd>",
            if text.is_empty() {
                "Not reported".into()
            } else {
                escape(&text)
            }
        );
    }
    out.push_str("</dl>");
}

fn error(out: &mut String, message: &str) {
    let _ = write!(out, r#"<p role="alert">{}</p>"#, escape(message));
}

pub(super) fn integrations(a: &App) -> String {
    let mut out = String::from(
        r#"<section class="ps-set-card ps-parity"><h3 class="ps-set-h">Scrapling</h3>"#,
    );
    if !a.live() {
        out.push_str("<p>Connect the engine to check Scrapling availability.</p>");
    } else {
        match &a.scrapling {
            Ok(status) if status.is_null() => {
                out.push_str(r#"<p role="status">Loading Scrapling status…</p>"#)
            }
            Err(message) => error(&mut out, message),
            Ok(status) => {
                metadata(
                    &mut out,
                    status,
                    &[
                        ("health", "Runtime health"),
                        ("installed_version", "Installed"),
                        ("active_version", "Active"),
                        ("latest_upstream_version", "Latest upstream"),
                        ("known_good_version", "Known-good"),
                        ("compatibility_reason", "Compatibility"),
                        ("last_checked_utc", "Last checked (UTC)"),
                    ],
                );
                if !status["progress"].is_null() {
                    metadata(&mut out, status, &[("progress", "Update progress")]);
                }
                if !s(status, "prerequisite_failure").is_empty() {
                    metadata(
                        &mut out,
                        status,
                        &[("prerequisite_failure", "Local prerequisite")],
                    );
                }
                let capabilities = &status["capabilities"];
                metadata(
                    &mut out,
                    capabilities,
                    &[
                        ("cdp_attach_engines", "CDP attach engines"),
                        ("cdp_attach_runtime_ready", "CDP attach runtime ready"),
                    ],
                );
                let enabled = status["enabled"] != false;
                let repair = matches!(s(status, "health"), "missing" | "broken");
                let active = enabled
                    && !repair
                    && status["available"] != false
                    && !s(status, "active_version").is_empty();
                let latest = s(status, "latest_upstream_version");
                let updates_allowed = enabled
                    && status["progress"] == "available"
                    && !latest.is_empty()
                    && latest != s(status, "active_version")
                    && !list(&status["blocked_candidates"])
                        .iter()
                        .any(|candidate| candidate == latest || candidate["version"] == latest);
                out.push_str(r#"<div class="ps-parity-actions">"#);
                out.push_str(&action("scrapling-check", "", "Check for updates", a.busy));
                out.push_str(&action(
                    "scrapling-apply",
                    "",
                    if repair {
                        "Repair runtime"
                    } else {
                        "Update now"
                    },
                    a.busy
                        || status["progress"] == "installing"
                        || !(updates_allowed || enabled && repair),
                ));
                if let Some(on) = status["auto_update"].as_bool() {
                    out.push_str(&action(
                        "scrapling-auto",
                        "",
                        if on {
                            "Automatic updates: on"
                        } else {
                            "Automatic updates: off"
                        },
                        a.busy,
                    ));
                }
                out.push_str("</div><h4>Extract from a page</h4><p>Enter the exact origin you are authorized to inspect. Use a running profile for owned page HTML or CDP attach.</p>");
                let (controls, blocked) =
                    controls::extract_controls(a, capabilities["cdp_attach_runtime_ready"] == true);
                out.push_str(&controls);
                out.push_str(&action(
                    "scrapling-extract",
                    "",
                    "Extract page",
                    a.busy || !active || blocked,
                ));
                if !active {
                    out.push_str("<p>Extraction requires an active Scrapling runtime.</p>");
                }
                match &a.scrapling_preview {
                    Ok(result) if !result.is_null() => {
                        out.push_str("<h4>Extraction preview</h4>");
                        metadata(
                            &mut out,
                            result,
                            &[
                                ("status", "Status"),
                                ("page_ref", "Page"),
                                ("runtime_version", "Runtime"),
                                ("runtime_generation", "Runtime generation"),
                                ("links", "Links"),
                                ("truncated", "Truncated"),
                                ("warnings", "Warnings"),
                            ],
                        );
                        controls::failure(&mut out, result);
                        let _ = write!(
                            out,
                            r#"<pre class="ps-code">{}</pre>"#,
                            escape(
                                &serde_json::to_string_pretty(&result["rows"]).unwrap_or_default()
                            )
                        );
                    }
                    Err(message) => error(&mut out, message),
                    _ => {}
                }
            }
        }
        if let Some(job) = &a.scrapling_extraction {
            let message = if job.cancel_requested {
                "Cancellation requested; waiting for extraction settlement."
            } else if job.cancel_pending {
                "Requesting extraction cancellation…"
            } else {
                "Extraction is running."
            };
            let _ = write!(out, "<p role=\"status\">{message}</p>");
            out.push_str(&action(
                "scrapling-extract-cancel",
                &job.job_id,
                "Cancel extraction",
                job.cancel_pending || job.cancel_requested,
            ));
        }
        out.push_str(&action("scrapling-refresh", "", "Refresh status", a.busy));
    }
    out.push_str(r#"</section><section class="ps-set-card ps-parity"><h3 class="ps-set-h">Numera Core v2 (NCB-2)</h3>"#);
    match &a.core_v2 {
        _ if !a.live() => out.push_str("<p>Connect the engine to check provider availability.</p>"),
        Ok(provider) if provider.is_null() => {
            out.push_str(r#"<p role="status">Checking provider…</p>"#)
        }
        Ok(provider) => {
            let state = s(provider, "status");
            let label = match state {
                "missing" => "Missing",
                "incompatible" => "Incompatible",
                "installed" => "Installed",
                _ => "Unknown",
            };
            let _ = write!(
                out,
                r#"<p data-provider-status="{}">{label}</p>"#,
                escape(state)
            );
            metadata(
                &mut out,
                provider,
                &[
                    ("contract_major", "Contract major"),
                    ("installed_version", "Installed version"),
                    ("reason", "Reason"),
                ],
            );
        }
        Err(message) => error(&mut out, message),
    }
    if a.live() {
        out.push_str(&action("provider-refresh", "", "Refresh provider", a.busy));
    }
    out.push_str("</section>");
    out
}

fn profile_picker(a: &App, key: &str, running_only: bool) -> String {
    let options = std::iter::once((String::new(), "Choose profile".into()))
        .chain(
            a.profiles
                .iter()
                .filter(|p| !running_only || p["status"] == "running")
                .map(|p| (s(p, "id").into(), s(p, "name").into())),
        )
        .collect();
    select(
        "parity",
        key,
        "Profile",
        &a.parity_form[key],
        options,
        a.busy,
    )
}

fn fields(a: &App, origin: &str, selector: &str) -> String {
    input(
        "parity",
        origin,
        "Authorized page origin",
        &a.parity_form[origin],
        "url",
        "https://example.org",
    ) + &input(
        "parity",
        selector,
        "CSS selector",
        &a.parity_form[selector],
        "text",
        "main",
    )
}

fn outcome(row: &Value) -> String {
    let (icon, label) = match s(row, "outcome") {
        "succeeded" => ("check", "Succeeded"),
        "partial" => ("partial", "Partial"),
        "failed" => ("x", "Failed"),
        "cancelled" => ("stop", "Cancelled"),
        "outcome_unknown" => ("question", "Outcome unknown"),
        _ if row["status"] == "queued" => ("clock", "Queued"),
        _ if row["status"] == "running" => ("clock", "Running"),
        _ => ("question", "Outcome unknown"),
    };
    format!(
        r#"<span class="ps-workflow-outcome">{} {label}</span>"#,
        icon_at(icon, 16)
    )
}

fn profile_results(out: &mut String, run: &Value) {
    let Some(profiles) = run["per_profile_results"].as_array() else {
        return;
    };
    if profiles.is_empty() {
        return;
    }
    out.push_str("<details><summary>Profile and step results</summary><ul>");
    for profile in profiles.iter().take(4) {
        let _ = write!(
            out,
            "<li><strong>{}</strong> {}",
            escape(s(profile, "profile_id")),
            outcome(profile)
        );
        controls::failure(out, profile);
        if let Some(steps) = profile["steps"].as_array() {
            out.push_str("<ul>");
            for step in steps.iter().take(16) {
                let status = match s(step, "status") {
                    "succeeded" => "Succeeded",
                    "invalid_selector" => "Invalid selector",
                    "unavailable" => "Unavailable",
                    "failed" => "Failed",
                    "cancelled" => "Cancelled",
                    _ => "Outcome unknown",
                };
                let _ = write!(
                    out,
                    "<li>Step {}: {} ({status}); {} matches{}.",
                    number(step, "step"),
                    outcome(step),
                    number(step, "matches"),
                    if step["truncated"] == true {
                        "; Truncated"
                    } else {
                        ""
                    }
                );
                controls::failure(out, step);
                out.push_str("</li>");
            }
            if steps.len() > 16 {
                out.push_str("<li>Only the first 16 step results are shown.</li>");
            }
            out.push_str("</ul>");
        }
        out.push_str("</li>");
    }
    if profiles.len() > 4 {
        out.push_str("<li>Only the first 4 profile results are shown.</li>");
    }
    out.push_str("</ul></details>");
}

fn foreground_artifacts(out: &mut String, run: &Value) {
    match workflow_artifact_json(run) {
        Ok(Some(encoded)) => {
            let _ = write!(
                out,
                r#"<details class="ps-workflow-artifacts"><summary>Extracted results</summary><pre class="ps-code">{}</pre></details>"#,
                escape(&encoded)
            );
        }
        Err(message) => error(out, message),
        Ok(None) => {}
    }
}

pub(super) fn workflows(a: &App) -> String {
    let mut out = String::from(r#"<div class="ps-scroll">"#);
    out.push_str(&head(
        "Workflows",
        "Save authorized page extraction steps and review their run outcomes.",
    ));
    if !a.live() {
        out.push_str("<p>Connect the engine to use saved workflows.</p></div>");
        return out;
    }
    out.push_str(
        r#"<section class="ps-set-card ps-parity"><h3 class="ps-set-h">Saved workflows</h3>"#,
    );
    match &a.workflow_defs {
        Ok(definitions) if definitions.is_null() => {
            out.push_str(r#"<p role="status">Loading saved workflows…</p>"#)
        }
        Ok(definitions) if list(definitions).is_empty() => {
            out.push_str("<p>No workflows saved.</p>")
        }
        Ok(definitions) => {
            out.push_str("<ul>");
            for def in list(definitions) {
                let id = s(&def, "id");
                let label = s(&def, "name");
                let background = def["mode"] != "extract" || def["retain_results"] == true;
                let _ = write!(
                    out,
                    "<li>{}",
                    escape(if label.is_empty() { id } else { label })
                );
                if background && def["mode"] == "extract" {
                    for profile in strings(&def["profile_ids"]) {
                        let key = workflow_page_key(id, &profile);
                        if key.is_empty() {
                            continue;
                        }
                        let name = a
                            .profiles
                            .iter()
                            .find(|p| p["id"] == profile)
                            .map(|p| s(p, "name"))
                            .filter(|name| !name.is_empty())
                            .unwrap_or(&profile);
                        out.push_str(&controls::page_picker(
                            a,
                            &profile,
                            &key,
                            &format!("Page for {name}"),
                        ));
                    }
                }
                out.push_str(&action("workflow-run", id, "Run", a.busy || !background));
                out.push_str("</li>");
                if !background {
                    out.push_str("<li>This workflow does not retain results. Run it in the foreground through the CLI, or save a revision with result retention to run it here.</li>");
                }
            }
            out.push_str("</ul>");
        }
        Err(message) => error(&mut out, message),
    }
    out.push_str("<h4>New extraction workflow</h4>");
    out.push_str(&input(
        "parity",
        "workflow_name",
        "Name",
        &a.parity_form["workflow_name"],
        "text",
        "",
    ));
    out.push_str(&profile_picker(a, "workflow_profile", false));
    out.push_str(&fields(a, "workflow_origin", "workflow_selector"));
    let retain = a.parity_form["workflow_retain_results"] == true;
    let _ = write!(
        out,
        r#"<label class="ps-hcheck"><input type="checkbox" data-action="workflow-retain" {} {}> Retain extracted results</label><p>Background runs store selected results separately from run history for a limited time. You can preview or export them before they expire. Raw page HTML is never retained. Enable retention before saving this workflow.</p>"#,
        if retain { "checked" } else { "" },
        if a.busy { "disabled" } else { "" }
    );
    out.push_str(&action(
        "workflow-save",
        "",
        "Save workflow",
        a.busy || a.profiles.is_empty() || !retain,
    ));
    out.push_str(
        r#"</section><section class="ps-set-card ps-parity"><h3 class="ps-set-h">Run history</h3>"#,
    );
    out.push_str(&action(
        "workflow-refresh",
        "",
        "Refresh workflows and history",
        a.busy,
    ));
    if !a.workflow_result.is_null() {
        let _ = write!(
            out,
            r#"<p role="status">Latest workflow result: {}</p>"#,
            outcome(&a.workflow_result)
        );
        profile_results(&mut out, &a.workflow_result);
        controls::failure(&mut out, &a.workflow_result);
        foreground_artifacts(&mut out, &a.workflow_result);
    }
    match &a.workflow_runs {
        Ok(runs) if runs.is_null() => out.push_str(r#"<p role="status">Loading run history…</p>"#),
        Ok(runs) if list(runs).is_empty() => out.push_str("<p>No runs recorded.</p>"),
        Ok(runs) => {
            out.push_str("<ul>");
            for run in list(runs) {
                let id = s(&run, "run_id");
                let _ = write!(
                    out,
                    "<li><strong>{}</strong> <code>{}</code> {}",
                    escape(s(&run, "workflow_id")),
                    escape(id),
                    outcome(&run)
                );
                if matches!(s(&run, "status"), "queued" | "running")
                    && run["outcome"].is_null()
                    && run["cancelled"] != true
                {
                    out.push_str(&action("workflow-cancel", id, "Cancel", a.busy));
                }
                if run["cancelled"] == true && run["outcome"].is_null() {
                    out.push_str("<span role=\"status\">Cancellation requested; waiting for settlement.</span>");
                }
                controls::failure(&mut out, &run);
                profile_results(&mut out, &run);
                controls::retained(&mut out, a, &run);
                out.push_str("</li>");
            }
            out.push_str("</ul>");
        }
        Err(message) => error(&mut out, message),
    }
    out.push_str("</section></div>");
    out
}

#[cfg(target_arch = "wasm32")]
pub(super) fn browser_zones(zone: &str) -> (Vec<String>, bool) {
    crate::browser::timezones(zone)
}
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn browser_zones(zone: &str) -> (Vec<String>, bool) {
    let mut zones = LOCALES.map(|(_, z)| z.to_string()).to_vec();
    zones.extend(["Asia/Tehran".into(), "America/Los_Angeles".into()]);
    let valid = zones.contains(&zone.to_string());
    (zones, valid)
}

pub(super) fn profile_metadata(a: &App, ed: &Editor) -> String {
    let p = &ed.draft;
    let camoufox = camoufox_profile(p, a.default_engine());
    let mut out = String::from(
        r#"<section class="ps-parity ps-profile-metadata"><h3>Backend capabilities</h3>"#,
    );
    if camoufox && mobile_profile(p) {
        error(&mut out, CAMOUFOX_MOBILE_ERROR);
    }
    if p["_new"] == true || !a.live() {
        out.push_str(
            "<p>Save the profile and connect the engine to inspect effective capabilities.</p>",
        );
    } else {
        match &ed.capabilities {
            None => out.push_str(r#"<p role="status">Loading saved capabilities…</p>"#),
            Some(Err(message)) => error(&mut out, message),
            Some(Ok(report)) => {
                let label = if report["compatible"] == true {
                    "Compatible"
                } else {
                    "Incompatible"
                };
                let migration = match s(report, "migration_status") {
                    "requires_migration" => "Migration required",
                    "current" => "Current",
                    _ => "Not reported",
                };
                let _ = write!(out, "<p>Saved profile: {label}. {migration}.</p>");
                metadata(
                    &mut out,
                    report,
                    &[
                        ("engine_family", "Backend family"),
                        ("requested_os", "Requested OS"),
                        ("requested_mobile", "Requested mobile"),
                        ("effective_os", "Effective OS"),
                    ],
                );
                if let Some(fields) = report["fields"].as_object() {
                    out.push_str("<ul>");
                    for (field, support) in fields {
                        let _ = write!(
                            out,
                            "<li>{}: {} {}</li>",
                            escape(field),
                            escape(s(support, "status")),
                            escape(s(support, "reason"))
                        );
                    }
                    out.push_str("</ul>");
                }
            }
        }
        if camoufox_profile(&ed.base, a.default_engine()) {
            out.push_str("<h3>Effective identity</h3>");
            match &ed.identity {
                None => out.push_str(r#"<p role="status">Loading stored identity…</p>"#),
                Some(Err(message)) => error(&mut out, message),
                Some(Ok(record)) if record.is_null() => {
                    out.push_str("<p>No persisted identity reported.</p>")
                }
                Some(Ok(record)) if record["queued"] == true => {
                    out.push_str(r#"<p role="status">Regeneration queued. Camoufox will generate a new identity on the next launch.</p>"#);
                }
                Some(Ok(record)) => {
                    out.push_str("<p>Persisted Camoufox identity</p>");
                    if record["migration_status"] == "requires_migration" {
                        out.push_str("<p role=\"alert\">Identity migration required</p>");
                        error(&mut out, s(record, "migration_reason"));
                    }
                    metadata(
                        &mut out,
                        record,
                        &[
                            ("schema_version", "Schema"),
                            ("generator_version", "Generator"),
                            ("created_at", "Created"),
                            ("updated_at", "Updated"),
                        ],
                    );
                }
            }
            out.push_str(&action(
                "identity-regenerate",
                s(p, "id"),
                "Regenerate identity",
                a.busy
                    || p["status"] == "running"
                    || mobile_profile(p)
                    || !ed.editable()
                    || ed
                        .identity
                        .as_ref()
                        .and_then(|v| v.as_ref().ok())
                        .is_some_and(|v| v["queued"] == true),
            ));
        }
    }
    out.push_str("</section>");
    out
}
