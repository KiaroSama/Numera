use super::{
    automation_routes::{automation, result},
    profile_routes::Profiles,
};
use crate::browser::workflows::{self, Workflows, product::ProductStore};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) fn routes(state: Arc<Profiles>) -> Router {
    Router::new()
        .route("/api/workflows", get(list).post(save))
        .route("/api/workflows/{id}", delete(remove))
        .route("/api/workflows/{id}/run", post(run))
        .route("/api/workflows/runs", get(runs))
        .route("/api/workflows/runs/{run_id}/cancel", post(cancel))
        .route("/api/workflows/runs/{run_id}/results", get(retained))
        .route("/api/workflows/runs/{run_id}/export", post(export_retained))
        .route("/api/fleet/start", post(fleet_start))
        .route("/api/fleet/stop", post(fleet_stop))
        .route("/api/fleet/sync", post(fleet))
        .route(
            "/api/profiles/{id}/ip-check",
            get(ip_check).head(super::application::method_not_allowed),
        )
        .layer(DefaultBodyLimit::max(128 * 1024))
        .with_state(state)
}

async fn list(State(state): State<Arc<Profiles>>) -> Response {
    blocking(move || Ok(json!({"workflows":Workflows(&state.root).list_all()?}))).await
}

async fn save(State(state): State<Arc<Profiles>>, Json(workflow): Json<Value>) -> Response {
    blocking(move || Ok(Workflows(&state.root).save_definition(workflow)?)).await
}

async fn runs(State(state): State<Arc<Profiles>>) -> Response {
    blocking(move || Ok(json!({"runs":ProductStore(&state.root).runs()?}))).await
}

async fn cancel(State(state): State<Arc<Profiles>>, Path(run_id): Path<String>) -> Response {
    blocking(move || {
        Ok(
            serde_json::to_value(ProductStore(&state.root).cancel(&run_id)?)
                .map_err(std::io::Error::other)?,
        )
    })
    .await
}

async fn remove(State(state): State<Arc<Profiles>>, Path(id): Path<String>) -> Response {
    blocking(move || {
        Workflows(&state.root).delete(&id)?;
        Ok(json!({"deleted":true,"id":id}))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Run {
    #[serde(default)]
    profile_ids: Vec<String>,
    #[serde(default)]
    background: bool,
    #[serde(default)]
    page_bindings: std::collections::BTreeMap<String, String>,
}

async fn run(
    State(state): State<Arc<Profiles>>,
    Path(id): Path<String>,
    Json(input): Json<Run>,
) -> Response {
    blocking(move || {
        let now = crate::native_entry::now()?;
        let store = ProductStore(&state.root);
        let binding_value = serde_json::to_value(input.page_bindings).map_err(std::io::Error::other)?;
        let bindings = workflows::page_bindings(Some(&binding_value))?;
        match store.load(&id) {
            Ok(definition) => {
                let ids = definition.profiles(&input.profile_ids)?;
                if bindings.keys().any(|profile| !ids.contains(profile)) {
                    return Err(crate::browser::automation::invalid("Page bindings must reference selected profiles").into());
                }
                if input.background {
                    if !definition.retain_results {
                        return Err(crate::browser::automation::invalid(
                            "Background extraction requires retain_results=true; enable selected-result retention or run in the foreground",
                        ).into());
                    }
                    static SLOTS: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> =
                        std::sync::OnceLock::new();
                    let permit =
                        Arc::clone(SLOTS.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(4))))
                            .try_acquire_owned()
                            .map_err(|_| {
                                std::io::Error::new(
                                    std::io::ErrorKind::WouldBlock,
                                    "All background workflow slots are busy",
                                )
                            })?;
                    let admission = crate::ownership::update_admission::Reservation::begin(
                        &state.root,
                        "product-workflow",
                    )?;
                    let run = store.begin(&definition, now)?;
                    let response = serde_json::to_value(&run).map_err(std::io::Error::other)?;
                    drop(tokio::task::spawn_blocking(move || {
                        let (_admission, _permit) = (admission, permit);
                        if ProductStore(&state.root)
                            .execute(&automation(&state), &definition, &ids, &bindings, run, || false)
                            .is_err()
                        {
                            let log = crate::runtime_log::RuntimeLog::new(
                                &state.root.join("logs"),
                                "workflows",
                            );
                            log.event(
                                "ERROR",
                                "workflows",
                                "Background workflow did not publish a result",
                            );
                        }
                    }));
                    return Ok(response);
                }
                let run = store.begin(&definition, now)?;
                let report =
                    store.execute(&automation(&state), &definition, &ids, &bindings, run, || false)?;
                Ok(serde_json::to_value(report).map_err(std::io::Error::other)?)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if input.background || !bindings.is_empty() {
                    return Err(crate::browser::automation::invalid(
                        "Background runs and page bindings require an extraction workflow",
                    )
                    .into());
                }
                let workflow = Workflows(&state.root).admit_qa(&id)?;
                let report = workflows::run(
                    &automation(&state),
                    &workflow,
                    &input.profile_ids,
                    now,
                    || false,
                )?;
                Ok(serde_json::to_value(report).map_err(std::io::Error::other)?)
            }
            Err(error) => Err(error.into()),
        }
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fleet {
    profile_ids: Vec<String>,
    action: String,
    url: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FleetProfiles {
    profile_ids: Vec<String>,
}

async fn fleet_start(
    State(state): State<Arc<Profiles>>,
    Json(input): Json<FleetProfiles>,
) -> Response {
    fleet_batch(state, input.profile_ids, "launch".into(), None).await
}

async fn fleet_stop(
    State(state): State<Arc<Profiles>>,
    Json(input): Json<FleetProfiles>,
) -> Response {
    fleet_batch(state, input.profile_ids, "stop".into(), None).await
}

async fn fleet(State(state): State<Arc<Profiles>>, Json(input): Json<Fleet>) -> Response {
    fleet_batch(state, input.profile_ids, input.action, input.url).await
}

async fn fleet_batch(
    state: Arc<Profiles>,
    profile_ids: Vec<String>,
    action: String,
    url: Option<String>,
) -> Response {
    blocking(move || {
        workflows::fleet(
            &automation(&state),
            &profile_ids,
            &action,
            url.as_deref(),
            crate::native_entry::now()?,
            || false,
        )
    })
    .await
}

async fn retained(State(state): State<Arc<Profiles>>, Path(id): Path<String>) -> Response {
    retained_response(move || ProductStore(&state.root).retained(&id, crate::native_entry::now()?))
        .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Export {
    format: String,
}

async fn export_retained(
    State(state): State<Arc<Profiles>>,
    Path(id): Path<String>,
    Json(input): Json<Export>,
) -> Response {
    retained_response(move || {
        ProductStore(&state.root).export_retained(&id, &input.format, crate::native_entry::now()?)
    })
    .await
}

async fn retained_response(
    work: impl FnOnce() -> std::io::Result<Value> + Send + 'static,
) -> Response {
    match super::admission::blocking(work).await {
        Ok(Err(error)) if let Some(code) = workflows::product::result_error_code(&error) => {
            let status = if code == "result_expired" {
                StatusCode::GONE
            } else {
                StatusCode::NOT_FOUND
            };
            (
                status,
                [(axum::http::header::CACHE_CONTROL, "no-store")],
                Json(json!({"code":code,"error":error.to_string()})),
            )
                .into_response()
        }
        Ok(value) => result(value.map_err(Into::into)),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn ip_check(State(state): State<Arc<Profiles>>, Path(id): Path<String>) -> Response {
    blocking(move || workflows::profile_ip_check(&state.engine, &id, crate::native_entry::now()?))
        .await
}

async fn blocking(
    work: impl FnOnce() -> Result<Value, crate::storage::repo::RepoError> + Send + 'static,
) -> Response {
    match super::admission::blocking(work).await {
        Ok(outcome) => result(outcome),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
