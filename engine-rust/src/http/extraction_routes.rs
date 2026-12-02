use super::{
    automation_routes::{automation, result},
    profile_routes::Profiles,
};
use crate::integrations::{scrapling, scrapling_updates, worker_protocol::ExtractRequest};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) fn routes(state: Arc<Profiles>) -> Router {
    Router::new()
        .route("/api/integrations/scrapling/status", get(status))
        .route("/api/integrations/scrapling/extract", post(extract))
        .route("/api/profiles/{id}/pages", get(pages))
        .route(
            "/api/integrations/scrapling/extractions/{job_id}/cancel",
            post(cancel),
        )
        .route("/api/integrations/scrapling/updates/check", post(check))
        .route("/api/integrations/scrapling/updates/apply", post(apply))
        .route("/api/integrations/scrapling/updates/config", put(config))
        .route("/api/providers/numera-core-v2", get(core_v2))
        .route("/api/profiles/{id}/capabilities", get(capabilities))
        .route("/api/profiles/{id}/effective-identity", get(identity))
        .route(
            "/api/profiles/{id}/effective-identity/regenerate",
            post(regenerate_identity),
        )
        .layer(DefaultBodyLimit::max(8 * 1024))
        .with_state(state)
}

async fn status(State(state): State<Arc<Profiles>>) -> Response {
    blocking(move || Ok(scrapling_updates::status(&state.root)?)).await
}
async fn pages(State(state): State<Arc<Profiles>>, Path(id): Path<String>) -> Response {
    blocking(move || Ok(automation(&state).list_pages(&id)?)).await
}

async fn extract(
    State(state): State<Arc<Profiles>>,
    Json(input): Json<ExtractRequest>,
) -> Response {
    match super::admission::blocking(move || {
        scrapling::extract(&state.root, &automation(&state), input, || false)
    })
    .await
    {
        Ok(Ok(response)) => {
            let status = if response.failure_code
                == Some(crate::integrations::worker_protocol::Failure::CdpUnsupported)
            {
                StatusCode::UNPROCESSABLE_ENTITY
            } else {
                StatusCode::OK
            };
            (
                status,
                [(axum::http::header::CACHE_CONTROL, "no-store")],
                Json(response),
            )
                .into_response()
        }
        Ok(Err(error)) => result(Err(error)),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
async fn check(State(state): State<Arc<Profiles>>) -> Response {
    blocking(move || Ok(scrapling_updates::check(&state.root)?)).await
}
async fn cancel(State(state): State<Arc<Profiles>>, Path(job_id): Path<String>) -> Response {
    // Cancellation must remain reachable while extraction admission slots are occupied.
    match crate::integrations::extraction_control::cancel(&state.root, &job_id) {
        Ok(()) => (
            StatusCode::ACCEPTED,
            Json(json!({"job_id":job_id,"cancel_requested":true})),
        )
            .into_response(),
        Err(error) => result(Err(error.into())),
    }
}
async fn apply(State(state): State<Arc<Profiles>>) -> Response {
    blocking(move || Ok(scrapling_updates::apply(&state.root, || false)?)).await
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    auto_update: bool,
}
async fn config(State(state): State<Arc<Profiles>>, Json(input): Json<Config>) -> Response {
    blocking(move || {
        Ok(scrapling_updates::config(
            &state.root,
            Some(input.auto_update),
        )?)
    })
    .await
}
async fn capabilities(State(state): State<Arc<Profiles>>, Path(id): Path<String>) -> Response {
    blocking(move || {
        crate::browser::profile_inspection::capabilities(
            &state.engine,
            &id,
            crate::native_entry::now()?,
        )
    })
    .await
}
async fn identity(State(state): State<Arc<Profiles>>, Path(id): Path<String>) -> Response {
    identity_response(state, id, false).await
}
async fn regenerate_identity(
    State(state): State<Arc<Profiles>>,
    Path(id): Path<String>,
) -> Response {
    identity_response(state, id, true).await
}
async fn identity_response(state: Arc<Profiles>, id: String, regenerate: bool) -> Response {
    blocking(move || {
        crate::browser::profile_inspection::identity(
            &state.engine,
            &state.host,
            &id,
            crate::native_entry::now()?,
            regenerate,
        )
    })
    .await
}
async fn core_v2() -> Json<crate::browser::providers::numera_core_v2::CoreV2Descriptor> {
    Json(crate::browser::providers::numera_core_v2::describe_status())
}
async fn blocking(
    work: impl FnOnce() -> Result<Value, crate::storage::repo::RepoError> + Send + 'static,
) -> Response {
    match super::admission::blocking(work).await {
        Ok(outcome) => result(outcome),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
