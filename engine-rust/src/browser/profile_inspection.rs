use crate::{
    browser::{effective_identity, provider, registry::OptionsFamily},
    ownership::claims,
    storage::{
        locks::SessionLease,
        paths::safe_id,
        repo::{ProfileRepo, RepoError},
    },
};
use serde_json::{Value, json};
use std::io;

fn profile(repo: &ProfileRepo, id: &str, now: f64) -> Result<crate::models::Profile, RepoError> {
    safe_id(id).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Invalid profile ID"))?;
    repo.materialize(id, now)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Profile not found").into())
}

pub(crate) fn backend_report(
    record: &Value,
    now: f64,
) -> Result<Option<provider::BackendCapabilityReport>, RepoError> {
    let mut profile = crate::conversion::to_engine(record, now)
        .map_err(|error| RepoError::UnconvertibleProfile(error.to_string()))?;
    if OptionsFamily::builtin(&profile.engine).is_none() {
        return Ok(None);
    }
    if profile.engine == "camoufox"
        && let Some(requested) = record["os"].as_str().filter(|os| !os.is_empty())
        && !matches!(
            requested,
            "Windows" | "windows" | "macOS" | "Linux" | "Android" | "iOS"
        )
    {
        // The dashboard converter otherwise substitutes Windows for unknown labels.
        profile.fingerprint.os = requested.into();
    }
    Ok(Some(provider::backend_capability_report(
        &profile,
        &profile.engine,
    )?))
}

pub(crate) fn capabilities(repo: &ProfileRepo, id: &str, now: f64) -> Result<Value, RepoError> {
    let profile = profile(repo, id, now)?;
    let backend = if profile.engine.is_empty() {
        "playwright"
    } else {
        &profile.engine
    };
    let report = provider::backend_capability_report(&profile, backend)?;
    Ok(serde_json::to_value(report).map_err(io::Error::other)?)
}

pub(crate) fn identity(
    repo: &ProfileRepo,
    host: &str,
    id: &str,
    now: f64,
    regenerate: bool,
) -> Result<Value, RepoError> {
    let directory = repo.root.join("user-data").join(
        safe_id(id)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Invalid profile ID"))?,
    );
    if regenerate {
        let _lease = SessionLease::acquire(&SessionLease::path_for(&repo.root, id)?)?;
        claims::refuse_if_busy(&repo.root, id, host).map_err(|_| {
            io::Error::new(
                io::ErrorKind::WouldBlock,
                "Stop the owned profile session before regenerating its identity",
            )
        })?;
        let profile = profile(repo, id, now)?;
        if OptionsFamily::builtin(&profile.engine) != Some(OptionsFamily::Camoufox) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Regeneration requires a Camoufox profile",
            )
            .into());
        }
        effective_identity::regenerate_effective_identity(&directory, id)?;
        return Ok(json!({"profile_id":id,"pending":true}));
    }
    let profile = profile(repo, id, now)?;
    if OptionsFamily::builtin(&profile.engine) != Some(OptionsFamily::Camoufox) {
        return Ok(Value::Null);
    }
    let record = effective_identity::load_effective_identity(&directory, id)?;
    let reason = record.as_ref().and_then(|record| record.migration_reason());
    let mut value = serde_json::to_value(record).map_err(io::Error::other)?;
    if let Some(reason) = reason {
        value["migration_status"] = "requires_migration".into();
        value["migration_reason"] = reason.into();
    }
    Ok(value)
}
