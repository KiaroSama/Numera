use super::super::adapter::{PROTOCOL, frame};
#[cfg(unix)]
use super::owned_exec;
#[cfg(feature = "test-support")]
use super::testing;
use super::{Worker, cloak, driver, error_category, operation, send};
use crate::{native_input::Input, runtime_log::RuntimeLog};
use serde_json::json;
use std::{
    io::{self, BufReader},
    path::PathBuf,
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

async fn run() -> io::Result<()> {
    let directory = std::env::var_os("NUMERA_ADAPTER_LOG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("logs"));
    let log = RuntimeLog::new(&directory, "browser-adapter");
    log.event(
        "INFO",
        "numera.browser-adapter",
        "Starting native SDK protocol=1",
    );
    let cancelled = Arc::new(AtomicBool::new(false));
    let closed = Arc::new(AtomicBool::new(false));
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let cancel = Arc::clone(&cancelled);
    #[cfg(feature = "test-support")]
    let schedule = testing::Schedule::from_environment()?;
    #[cfg(feature = "test-support")]
    let input_schedule = Arc::clone(&schedule);
    let input = std::thread::spawn(move || {
        #[cfg(feature = "test-support")]
        let input = Input::with_wait(io::stdin(), cancel, input_schedule.wait())
            .expect("Test scheduling wait is bounded")
            .with_observer(input_schedule);
        #[cfg(not(feature = "test-support"))]
        let input = Input::new(io::stdin(), cancel);
        let mut reader = BufReader::new(input);
        loop {
            let result = frame(&mut reader);
            let done = !matches!(result, Ok(Some(_)));
            if sender.blocking_send(result).is_err() || done {
                break;
            }
        }
    });
    let mut output = io::stdout().lock();
    let mut worker = Worker::default();
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut closing = None;
    let mut close_started = None;
    let mut failed = None;
    let result = async {
        loop {
            if closed.load(Ordering::Acquire) { break; }
            let request = tokio::select! {
                request = receiver.recv() => match request { Some(request) => request?, None => break },
                _ = tokio::time::sleep(Duration::from_millis(25)) => {
                    #[cfg(feature = "test-support")]
                    schedule.idle(worker.context.is_some());
                    if worker.context.is_none() && Instant::now() >= deadline {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "SDK input deadline exceeded"));
                    }
                    continue;
                }
            };
            let Some(request) = request else { break; };
            let id = request["id"].as_u64().filter(|id| *id > 0)
                .filter(|_| request["protocol"].as_u64() == Some(PROTOCOL))
                .ok_or_else(|| io::Error::other("Invalid SDK protocol envelope"))?;
            let label = operation(&request);
            if label == "close" && worker.initialized { closing = Some(id); close_started = Some(Instant::now()); break; }
            let start = Instant::now();
            let mut result = worker.execute(&request, &closed).await;
            if let Some(denial) = worker.cloak.as_ref().and_then(cloak::Prepared::denial) {
                result = Err(denial.into_error().into());
            }
            // SDK errors can embed credentials, request URLs and source text.
            // Only an allowlisted operation and the native error category leave
            // this boundary; never format the vendor error itself.
            log.message("INFO", "numera.browser-adapter", &format!("SDK timing operation={label} elapsed_ns={}", start.elapsed().as_nanos()));
            match result {
                Ok(value) => {
                    if label == "open" { log.event("INFO", "numera.browser-adapter", "Persistent context opened"); }
                    if let Err(error) = send(&mut output, id, Ok(value)) {
                        if error.kind() == io::ErrorKind::InvalidData {
                            log.event("ERROR", "numera.browser-adapter", "SDK response encoding failed");
                            send(&mut output, id, Err("sdk"))?;
                        }
                        return Err(error);
                    }
                }
                Err(error) => {
                    if label == "open" && let Some(camoufox) = &worker.camoufox {
                        log.message("ERROR", "numera.browser-adapter", &format!("Camoufox preparation failed phase={}", camoufox.phase));
                    }
                    log.message("ERROR", "numera.browser-adapter", &format!("SDK operation failed category={}",error_category(&error)));
                    // Report cleanup separately only after observing the
                    // native guards. Vendor error text cannot set this flag.
                    failed = Some((id, error_category(&error) == "identity-migration"));
                    return Err(io::Error::other("SDK operation failed"));
                }
            }
        }
        Ok(())
    }.await;
    cancelled.store(true, Ordering::Release);
    receiver.close();
    drop(receiver);
    let input_ok = input.join().is_ok();
    let cleanup_started = Instant::now();
    let cleanup_ok = worker.cleanup().await && input_ok;
    if let Some(started) = close_started {
        log.message(
            "INFO",
            "numera.browser-adapter",
            &format!(
                "SDK timing operation=close elapsed_ns={}",
                started.elapsed().as_nanos()
            ),
        );
    }
    log.message(
        "INFO",
        "numera.browser-adapter",
        &format!(
            "SDK timing operation=cleanup elapsed_ns={}",
            cleanup_started.elapsed().as_nanos()
        ),
    );
    if let Some((id, identity_migration)) = failed {
        send(
            &mut output,
            id,
            Err(if !cleanup_ok {
                "sdk-cleanup"
            } else if identity_migration {
                "identity-migration"
            } else {
                "sdk"
            }),
        )?;
    }
    if let Some(id) = closing {
        send(
            &mut output,
            id,
            if cleanup_ok {
                Ok(json!({"closing":true}))
            } else {
                Err("cleanup")
            },
        )?;
    }
    log.event(
        "INFO",
        "numera.browser-adapter",
        if result.is_ok() && cleanup_ok {
            "Finished exit=0"
        } else {
            "Finished exit=1"
        },
    );
    result?;
    if !cleanup_ok {
        return Err(io::Error::other("SDK cleanup failed"));
    }
    Ok(())
}

pub(super) fn main() -> ExitCode {
    #[cfg(unix)]
    if let Some(code) = owned_exec::enter() {
        return code;
    }
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if arguments.len() == 1 && arguments[0] == "--build-info" {
        let result = crate::native_build::identity().and_then(|mut identity| {
            identity["component"] = "browser-runtime".into();
            serde_json::to_writer(io::stdout().lock(), &identity).map_err(io::Error::other)
        });
        return if result.is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if arguments.len() == 1 && arguments[0] == "--metadata" {
        return if serde_json::to_writer(io::stdout().lock(), &driver::metadata()).is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    if !arguments.is_empty() {
        return ExitCode::FAILURE;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    match runtime {
        Ok(runtime) if runtime.block_on(run()).is_ok() => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}
