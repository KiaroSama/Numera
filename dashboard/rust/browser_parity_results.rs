use super::*;

fn expired(error: &ApiError) -> bool {
    error.status == 410 || error.kind == "result_expired"
}

const EXPIRED: &str = "The retained result expired. Run the workflow again to export new results.";

pub(super) async fn load(id: &str) -> Result<(), ApiError> {
    let path = workflow_path(RUNS, id, "results")?;
    let result = request("GET", &path, None)
        .await
        .and_then(|value| {
            if value["run_id"] != id || !value["artifacts"].is_array() {
                return Err(fail("The engine returned an invalid workflow result."));
            }
            workflow_artifact_json(&value).map_err(fail)?;
            Ok(value)
        })
        .map_err(|error| {
            if expired(&error) {
                EXPIRED.to_owned()
            } else {
                error.message
            }
        });
    if alive() {
        change(|a| {
            if a.live() {
                a.workflow_results.insert(id.into(), result);
            }
        });
    }
    Ok(())
}

pub(super) async fn export(id: &str, format: &str) -> Result<(), ApiError> {
    let path = workflow_path(RUNS, id, "export")?;
    let result = match request("POST", &path, Some(json!({"format":format}))).await {
        Ok(value) => value,
        Err(error) if expired(&error) => {
            if alive() {
                change(|a| {
                    a.workflow_results.insert(id.into(), Err(EXPIRED.into()));
                    a.say(EXPIRED, true);
                });
            }
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    let content = result["content"]
        .as_str()
        .filter(|_| result["run_id"] == id && result["format"] == format)
        .ok_or_else(|| fail("The engine returned an invalid workflow export."))?;
    if alive() {
        download(
            &format!("workflow-{}-results.{format}", filename(id)),
            content,
            if format == "csv" {
                "text/csv"
            } else {
                "application/json"
            },
        )?;
        change(|a| a.say("Workflow results downloaded.", false));
    }
    Ok(())
}
