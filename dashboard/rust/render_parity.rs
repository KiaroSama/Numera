use super::*;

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
                let enabled = status["enabled"] != false;
                let active = enabled
                    && status["available"] != false
                    && !s(status, "active_version").is_empty();
                let latest = s(status, "latest_upstream_version");
                let updates_allowed = enabled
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
                    "Update now",
                    a.busy || !updates_allowed,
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
                out.push_str("</div><h4>Extract from an open page</h4><p>Choose a running profile and enter the exact origin of the page you are authorized to inspect.</p>");
                let available = a
                    .profiles
                    .iter()
                    .any(|profile| profile["status"] == "running");
                out.push_str(&profile_picker(a, "extract_profile", true));
                out.push_str(&fields(a, "extract_origin", "extract_selector"));
                out.push_str(&action(
                    "scrapling-extract",
                    "",
                    "Extract page",
                    a.busy || !active || !available,
                ));
                if !active {
                    out.push_str("<p>Extraction requires an active Scrapling runtime.</p>");
                }
                if !available {
                    out.push_str("<p>Open a profile before extracting.</p>");
                }
                match &a.scrapling_preview {
                    Ok(result) if !result.is_null() => {
                        out.push_str("<h4>Extraction preview</h4>");
                        metadata(
                            &mut out,
                            result,
                            &[
                                ("status", "Status"),
                                ("runtime_version", "Runtime"),
                                ("truncated", "Truncated"),
                                ("warnings", "Warnings"),
                            ],
                        );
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
                let _ = write!(
                    out,
                    "<li>{} {}</li>",
                    escape(if label.is_empty() { id } else { label }),
                    action("workflow-run", id, "Run", a.busy)
                );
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
    out.push_str(&action(
        "workflow-save",
        "",
        "Save workflow",
        a.busy || a.profiles.is_empty(),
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
