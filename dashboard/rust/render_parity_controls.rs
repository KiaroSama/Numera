use super::*;

pub(super) fn page_picker(a: &App, profile: &str, key: &str, label: &str) -> String {
    let mut options = vec![(
        String::new(),
        "Auto (only when one eligible page matches)".into(),
    )];
    let status = match a.owned_pages.get(profile) {
        Some(Ok(pages)) => {
            options.extend(pages.iter().map(|p| {
                let title = s(p, "title");
                let origin = s(p, "origin");
                (
                    s(p, "page_ref").to_owned(),
                    if title.is_empty() {
                        origin.to_owned()
                    } else {
                        format!("{origin} · {title}")
                    },
                )
            }));
            if pages.is_empty() {
                "No eligible pages found."
            } else {
                ""
            }
        }
        Some(Err(message)) => message,
        None if profile.is_empty() => "Choose a profile to list its open pages.",
        None => "Refresh pages to list the profile's open pages.",
    };
    let selected = s(&a.parity_form, key);
    if !selected.is_empty() && !options.iter().any(|(page, _)| page == selected) {
        options.push((
            selected.to_owned(),
            "Previous page unavailable; choose another page".into(),
        ));
    }
    let value = if selected.is_empty() {
        json!("")
    } else {
        json!(selected)
    };
    let mut out = select(
        "parity",
        key,
        label,
        &value,
        options,
        a.busy || profile.is_empty(),
    );
    out.push_str(&action(
        "parity-pages",
        profile,
        "Refresh pages",
        a.busy || profile.is_empty(),
    ));
    if !status.is_empty() {
        let _ = write!(out, r#"<p role="status">{}</p>"#, escape(status));
    }
    out
}

pub(super) fn extract_controls(a: &App, runtime_ready: bool) -> (String, bool) {
    let f = &a.parity_form;
    let profile = s(f, "extract_profile");
    let mode = s(f, "extract_mode");
    let chromium = a.chromium_profile(profile);
    let cd = mode == "cdp_attach";
    let isolated = mode == "isolated_http";
    let mut out = String::new();
    if !isolated {
        out.push_str(&profile_picker(a, "extract_profile", true));
    }
    let options = [
        ("owned_html", "Owned page HTML"),
        ("isolated_http", "Isolated HTTP"),
        ("cdp_attach", "CDP attach (Chromium)"),
    ]
    .map(|(key, label)| (key.into(), label.into()))
    .to_vec();
    let default = json!("owned_html");
    let modes = select(
        "parity",
        "extract_mode",
        "Extraction mode",
        if mode.is_empty() {
            &default
        } else {
            &f["extract_mode"]
        },
        options,
        a.busy,
    );
    out.push_str(&if chromium && runtime_ready {
        modes
    } else {
        modes.replace(
            "<option value=\"cdp_attach\"",
            "<option disabled value=\"cdp_attach\"",
        )
    });
    if !chromium
        && !profile.is_empty()
        && a.profiles
            .iter()
            .find(|p| p["id"] == profile)
            .is_some_and(|p| camoufox_profile(p, a.default_engine()))
    {
        out.push_str("<p>Camoufox/Firefox is parser_only; cdp_attach is Chromium-only</p>");
    } else if chromium && !runtime_ready {
        out.push_str("<p>The active Scrapling runtime does not support cdp_attach.</p>");
    }
    if isolated {
        out.push_str(&input(
            "parity",
            "extract_url",
            "Authorized page URL",
            &f["extract_url"],
            "url",
            "https://example.org/page",
        ));
    } else {
        out.push_str(&page_picker(a, profile, "extract_page", "Page"));
    }
    out.push_str(&fields(a, "extract_origin", "extract_selector"));
    for (key, label) in [
        (
            "extract_links",
            "Extract links (uses the page’s base URL and skips file:// links)",
        ),
        ("extract_adaptive", "Match selectors adaptively"),
        ("extract_new_context", "Use a new CDP context"),
    ] {
        if key != "extract_new_context" || cd {
            let _ = write!(
                out,
                r#"<label class="ps-hcheck"><input type="checkbox" data-action="scrapling-toggle" data-id="{key}" {} {}> {label}</label>"#,
                if f[key] == true { "checked" } else { "" },
                if a.busy { "disabled" } else { "" }
            );
        }
    }
    (
        out,
        (!isolated && profile.is_empty()) || (cd && (!chromium || !runtime_ready)),
    )
}

pub(super) fn failure(out: &mut String, result: &Value) {
    let code = s(result, "failure_code");
    if !code.is_empty() {
        let _ = write!(
            out,
            r#" <span class="ps-country-badge">Failure: <code>{}</code></span>"#,
            escape(code)
        );
    }
}

pub(super) fn retained(out: &mut String, a: &App, run: &Value) {
    let id = s(run, "run_id");
    let can_preview = !id.is_empty()
        && !matches!(s(run, "status"), "queued" | "running")
        && (run["result_ref"].is_string()
            || run["result_expires_at"].is_number()
            || run["retain_results"] == true
                && (run["status"] == "completed" || run["outcome"].is_string()));
    if !can_preview {
        return;
    }
    let result = a.workflow_results.get(id);
    out.push_str(&action(
        "workflow-results",
        id,
        if result.is_some() {
            "Refresh results"
        } else {
            "View results"
        },
        a.busy,
    ));
    match result {
        Some(Ok(value)) => {
            let encoded = match workflow_artifact_json(value) {
                Ok(encoded) => encoded,
                Err(message) => {
                    error(out, message);
                    return;
                }
            };
            out.push_str(
                r#"<section class="ps-workflow-artifacts" aria-label="Retained workflow result">"#,
            );
            metadata(out, value, &[("workflow_revision", "Workflow revision")]);
            profile_results(out, &json!({"per_profile_results":value["steps"]}));
            for step in value["steps"].as_array().into_iter().flatten().take(16) {
                failure(out, step);
            }
            for artifact in value["artifacts"].as_array().into_iter().flatten().take(16) {
                let source = artifact.get("result").unwrap_or(artifact);
                metadata(
                    out,
                    source,
                    &[
                        ("page_ref", "Page"),
                        ("runtime_version", "Runtime version"),
                        ("runtime_generation", "Runtime generation"),
                    ],
                );
                failure(out, source);
            }
            if let Some(encoded) = encoded {
                let _ = write!(out, r#"<pre class="ps-code">{}</pre>"#, escape(&encoded));
            }
            out.push_str(&action("workflow-export-json", id, "Export JSON", a.busy));
            out.push_str(&action("workflow-export-csv", id, "Export CSV", a.busy));
            out.push_str("</section>");
        }
        Some(Err(message)) => error(out, message),
        None => {}
    }
}
