use super::{evaluate_raw, page_automation, text, values};
use crate::browser::owned_pages::{Failure, OwnedPageRef, Scope};
use playwright_rs::{BrowserContext, Page, server::channel_owner::ChannelOwner};
use serde_json::{Value, json};

fn origin(page: &Page) -> Option<String> {
    let url = reqwest::Url::parse(&page.url()).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.origin().ascii_serialization())
}

fn failure(code: Failure) -> Value {
    json!({"failure_code": code})
}

pub(super) async fn run(
    context: &BrowserContext,
    active: &Page,
    scope: &Scope,
    request: &Value,
    operation: &str,
) -> playwright_rs::Result<Value> {
    let pages = context.pages();
    if operation == "list-pages" {
        let mut result = Vec::new();
        for page in pages.iter().filter(|page| !page.is_closed()).take(64) {
            let Some(origin) = origin(page) else {
                continue;
            };
            let title = tokio::time::timeout(
                std::time::Duration::from_millis(50),
                evaluate_raw(
                    page,
                    "() => document.title.slice(0, 125)",
                    &Value::Null,
                    false,
                ),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|raw| values::decode(&raw).ok())
            .and_then(|value| value.as_str().map(str::to_owned))
            .unwrap_or_default();
            result.push(OwnedPageRef {
                page_ref: scope.page_ref(page.guid()),
                profile_id: scope.profile_id.clone(),
                session_generation: scope.session_generation,
                origin,
                title,
                active: page.guid() == active.guid(),
            });
        }
        return Ok(json!({"pages":result}));
    }
    let authorized = text(request, "origin")?;
    let page = if let Some(reference) = request["page_ref"].as_str() {
        if let Err(code) = scope.check_ref(reference) {
            return Ok(failure(code));
        }
        match pages
            .iter()
            .find(|page| !page.is_closed() && scope.page_ref(page.guid()) == reference)
        {
            Some(page) => page,
            None => return Ok(failure(Failure::PageClosed)),
        }
    } else {
        let mut eligible = pages
            .iter()
            .filter(|page| !page.is_closed() && origin(page).as_deref() == Some(authorized));
        let Some(page) = eligible.next() else {
            return Ok(failure(Failure::PageNotFound));
        };
        if eligible.next().is_some() {
            return Ok(failure(Failure::PageAmbiguous));
        }
        page
    };
    if origin(page).as_deref() != Some(authorized) {
        return Ok(failure(Failure::OriginDenied));
    }
    let result = if operation == "selected-page-target" {
        let session = match context.new_cdp_session(page).await {
            Ok(session) => session,
            Err(_) if page.is_closed() => return Ok(failure(Failure::PageClosed)),
            Err(error) => return Err(error),
        };
        let response = session.send("Target.getTargetInfo", None).await;
        session.detach().await?;
        response.map(|value| json!({"target_id":value["targetInfo"]["targetId"]}))
    } else {
        page_automation::html_snapshot(page, request).await
    };
    match result {
        Ok(mut output) => {
            output["page_ref"] = scope.page_ref(page.guid()).into();
            Ok(output)
        }
        Err(_) if page.is_closed() => Ok(failure(Failure::PageClosed)),
        Err(error) => Err(error),
    }
}
