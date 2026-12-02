use crate::{
    ownership::session::Session,
    runtime_log::{NativePhase, RuntimeLog},
};
use serde_json::{Map, Value, json};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

pub(crate) const MAX_FRAME: usize = 1_048_576;
pub(crate) const PROTOCOL: u64 = 1;
/// The native owner acquires the lease and claim before any SDK operation.
/// Requests carry only effective SDK options, never a source-engine command.
struct PendingWrite {
    bytes: Vec<u8>,
    answer: mpsc::SyncSender<io::Result<()>>,
}
pub struct Adapter {
    session: Session,
    output: Option<Receiver<io::Result<Value>>>,
    input: Option<mpsc::SyncSender<PendingWrite>>,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
    sequence: u64,
    metadata: Value,
    relay: Option<crate::network::relay::Relay>,
    log: Option<RuntimeLog>,
    leader_exited: Arc<AtomicBool>,
}
fn join_worker(
    worker: &mut Option<JoinHandle<()>>,
    deadline: std::time::Instant,
    label: &str,
) -> io::Result<()> {
    while worker.as_ref().is_some_and(|worker| !worker.is_finished()) {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Browser adapter {label} is still settling; its owner is retained"),
            ));
        }
        thread::sleep(remaining.min(Duration::from_millis(5)));
    }
    if let Some(worker) = worker.take() {
        worker
            .join()
            .map_err(|_| io::Error::other(format!("Browser adapter {label} failed")))?;
    }
    Ok(())
}
struct ReplyPipe {
    pipe: crate::ownership::capture::Pipe,
    leader_exited: Arc<AtomicBool>,
}
impl Read for ReplyPipe {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        loop {
            // Interrupted is not evidence that the pipe has no accepted
            // bytes. Preserve it separately from WouldBlock on POSIX.
            #[cfg(unix)]
            let available = match self.pipe.read(bytes) {
                Ok(count) => Some(count),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => None,
                Err(error) => return Err(error),
            };
            #[cfg(not(unix))]
            let available = self.pipe.available(bytes)?;
            match available {
                Some(count) => return Ok(count),
                // Drain all bytes accepted before producer death before
                // reporting EOF. This preserves a final complete frame even
                // when the reader thread was descheduled at leader exit.
                None if self.leader_exited.load(Ordering::Acquire) => return Ok(0),
                // Wake as soon as reply bytes arrive, and still recheck
                // producer state when an inherited pipe remains open.
                #[cfg(unix)]
                None => self.pipe.wait_readable(Duration::from_millis(10))?,
                #[cfg(not(unix))]
                None => thread::sleep(Duration::from_millis(10)),
            }
        }
    }
}
enum RpcWait {
    Write,
    Reply,
}
fn receive_before<T>(
    receiver: &Receiver<io::Result<T>>,
    session: &mut Session,
    deadline: std::time::Instant,
    (observe_exit, startup_sensitive): (bool, bool),
    leader_exited: &AtomicBool,
    stage: RpcWait,
) -> io::Result<T> {
    let (message, disconnected) = match stage {
        RpcWait::Write => (
            "Browser adapter request write did not complete",
            io::ErrorKind::TimedOut,
        ),
        RpcWait::Reply => (
            "Browser adapter did not provide a complete response",
            io::ErrorKind::UnexpectedEof,
        ),
    };
    loop {
        if startup_sensitive {
            session.check_startup_cancelled()?;
        }
        match receiver.recv_timeout(
            deadline
                .saturating_duration_since(std::time::Instant::now())
                .min(Duration::from_millis(10)),
        ) {
            Ok(result) => return result,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::new(disconnected, message));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if std::time::Instant::now() >= deadline {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, message));
                }
                if observe_exit && session.child_mut()?.try_wait()?.is_some() {
                    leader_exited.store(true, Ordering::Release);
                    if matches!(stage, RpcWait::Write) {
                        return receiver.try_recv().unwrap_or_else(|_| {
                            Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "Browser adapter exited before completing the request",
                            ))
                        });
                    }
                    // The one pipe reader drains accepted bytes then reports
                    // EOF. Do not race a valid buffered final frame with an
                    // immediate synthetic error from this observing thread.
                }
            }
        }
    }
}
struct RetainedWorkers {
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
    tree: Option<Value>,
}
impl RetainedWorkers {
    fn finish(&mut self, deadline: std::time::Instant) -> io::Result<()> {
        if let Some(tree) = &self.tree
            && !crate::ownership::recorded_tree::empty(tree)?
        {
            return Err(io::Error::other(
                "Browser adapter tree is not proved empty; I/O workers remain owned",
            ));
        }
        let writer = join_worker(&mut self.writer, deadline, "input writer");
        let reader = join_worker(&mut self.reader, deadline, "output reader");
        writer.and(reader)
    }
}
fn retained_workers() -> &'static std::sync::Mutex<Vec<RetainedWorkers>> {
    static WORKERS: std::sync::OnceLock<std::sync::Mutex<Vec<RetainedWorkers>>> =
        std::sync::OnceLock::new();
    WORKERS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}
/// Retry joining I/O workers whose adapter already requested shutdown. Their
/// handles remain owned across failed cleanup rather than becoming detached.
pub fn retry_retained(budget: Duration) -> Vec<String> {
    let workers = std::mem::take(
        &mut *retained_workers()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    let deadline = std::time::Instant::now()
        .checked_add(budget)
        .unwrap_or_else(std::time::Instant::now);
    let mut pending = Vec::new();
    let mut errors = Vec::new();
    for mut workers in workers {
        if let Err(error) = workers.finish(deadline) {
            errors.push(error.to_string());
            pending.push(workers);
        }
    }
    retained_workers()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .extend(pending);
    errors
}
pub fn frame(reader: &mut impl BufRead) -> io::Result<Option<Value>> {
    bounded_frame(reader, MAX_FRAME)
}
/// Exercise the same native framing boundary at a smaller contract limit.
#[cfg(feature = "test-support")]
pub fn frame_with_limit(reader: &mut impl BufRead, limit: usize) -> io::Result<Option<Value>> {
    if limit == 0 || limit > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid adapter frame limit",
        ));
    }
    bounded_frame(reader, limit)
}
fn bounded_frame(reader: &mut impl BufRead, limit: usize) -> io::Result<Option<Value>> {
    let mut bytes = Vec::new();
    loop {
        let (count, end, eof) = {
            let available = reader.fill_buf()?;
            let eof = available.is_empty();
            let count = available
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(available.len(), |index| index + 1);
            if bytes.len() + count > limit {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Browser adapter frame exceeds limit",
                ));
            }
            bytes.extend_from_slice(&available[..count]);
            (
                count,
                available.get(count.saturating_sub(1)) == Some(&b'\n'),
                eof,
            )
        };
        reader.consume(count);
        if eof {
            return if bytes.is_empty() {
                Ok(None)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Browser adapter ended inside a frame",
                ))
            };
        }
        if end {
            break;
        }
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "Browser adapter frame is not UTF8 JSON",
        )
    })?;
    if !value.is_object() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Browser adapter frame is not an object",
        ));
    }
    Ok(Some(value))
}
fn request_bytes(
    operation: &str,
    mut fields: Map<String, Value>,
    sequence: u64,
) -> io::Result<Vec<u8>> {
    fields.extend(Map::from_iter([
        ("protocol".into(), PROTOCOL.into()),
        ("id".into(), sequence.into()),
        ("operation".into(), operation.into()),
    ]));
    let mut bytes = serde_json::to_vec(&fields).map_err(io::Error::other)?;
    bytes.push(b'\n');
    if bytes.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Browser adapter request exceeds frame limit",
        ));
    }
    Ok(bytes)
}
/// Remove application credentials and inherited ownership markers before the
/// SDK adapter is born. Its request carries the resolved browser options.
pub fn restrict_environment(command: &mut Command) {
    for key in [
        "NUMERA_API_TOKEN",
        "NUMERA_PASSWORD",
        "NUMERA_JOB_ARGUMENT_KEY",
        "NUMERA_UPDATE_TOKEN",
        "NUMERA_UPDATE_TICKET",
        "NUMERA_UPDATE_ACTIVATION",
        "NUMERA_TREE",
        "NUMERA_READY_FILE",
        "NUMERA_BROWSER_UNITS",
        "NUMERA_BROWSER_EXECUTABLE",
        "NUMERA_BROWSER_EXEC_OWNER",
        "NUMERA_BROWSER_PARENT_UNITS",
        "NUMERA_BROWSER_PARENT_SCOPE",
    ] {
        command.env_remove(key);
    }
}
impl Adapter {
    /// Check the largest sequence envelope before any destructive SDK operation.
    pub(crate) fn preflight(operation: &str, fields: Map<String, Value>) -> io::Result<()> {
        request_bytes(operation, fields, u64::MAX).map(|_| ())
    }
    pub fn spawn(
        root: &Path,
        id: &str,
        host: &str,
        command: &mut Command,
        budget: Duration,
    ) -> io::Result<Self> {
        Self::spawn_admitted(Session::admit(root, id, host)?, command, budget)
    }
    pub fn spawn_admitted(
        mut session: Session,
        command: &mut Command,
        budget: Duration,
    ) -> io::Result<Self> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        restrict_environment(command);
        #[cfg(unix)]
        session.own_browser_units(command)?;
        let log = command
            .get_envs()
            .find(|(key, _)| *key == "NUMERA_ADAPTER_LOG_DIR")
            .and_then(|(_, value)| value)
            .filter(|directory| !directory.is_empty())
            .map(|directory| RuntimeLog::file_only(Path::new(directory), "native-browser"));
        let started = std::time::Instant::now();
        let spawned = session.spawn(command, "browser SDK adapter");
        if let Some(log) = &log {
            log.timing(NativePhase::BrowserSpawn, started.elapsed());
        }
        spawned?;
        let stdout = session
            .child_mut()?
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("Browser adapter output missing"))?;
        let pipe = crate::ownership::capture::Pipe::Out(stdout);
        pipe.prepare()?;
        let mut stdin = session
            .child_mut()?
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("Browser adapter input missing"))?;
        let (input, writes) = mpsc::sync_channel::<PendingWrite>(1);
        #[cfg(feature = "test-support")]
        let writer_context = crate::ownership::test_support::capture();
        let writer = thread::spawn(move || {
            while let Ok(PendingWrite { bytes, answer }) = writes.recv() {
                let result = stdin.write_all(&bytes).and_then(|_| stdin.flush());
                let failed = result.is_err();
                let _ = answer.send(result);
                if failed {
                    break;
                }
            }
            drop(stdin);
            #[cfg(feature = "test-support")]
            crate::ownership::test_support::with_context(writer_context, || {
                crate::ownership::test_support::adapter_worker_end(0);
            });
        });
        let leader_exited = Arc::new(AtomicBool::new(false));
        let reader_exit = Arc::clone(&leader_exited);
        let (sender, output) = mpsc::sync_channel(8);
        #[cfg(feature = "test-support")]
        let reader_context = crate::ownership::test_support::capture();
        let reader = thread::spawn(move || {
            let mut input = BufReader::new(ReplyPipe {
                pipe,
                leader_exited: reader_exit,
            });
            loop {
                match frame(&mut input) {
                    Ok(Some(value)) => {
                        if sender.send(Ok(value)).is_err() {
                            break;
                        }
                    }
                    Ok(None) => {
                        let _ = sender.send(Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "Browser adapter output ended",
                        )));
                        break;
                    }
                    Err(error) => {
                        let _ = sender.send(Err(error));
                        break;
                    }
                }
            }
            drop(input);
            #[cfg(feature = "test-support")]
            crate::ownership::test_support::with_context(reader_context, || {
                crate::ownership::test_support::adapter_worker_end(1);
            });
        });
        let mut adapter = Self {
            session,
            output: Some(output),
            input: Some(input),
            reader: Some(reader),
            writer: Some(writer),
            sequence: 0,
            metadata: Value::Null,
            relay: None,
            log,
            leader_exited,
        };
        let hello = adapter.call("hello", Map::new(), budget);
        match hello {
            Ok(metadata) => {
                adapter.metadata = metadata;
                Ok(adapter)
            }
            Err(error) => Err(match adapter.finish(budget) {
                Ok(()) => error,
                Err(cleanup) => io::Error::new(
                    error.kind(),
                    format!("{error}; adapter startup cleanup failed: {cleanup}"),
                ),
            }),
        }
    }
    pub fn metadata(&self) -> &Value {
        &self.metadata
    }
    pub(crate) fn belongs_to(&self, root: &Path, id: &str, host: &str) -> bool {
        self.session.belongs_to(root, id, host)
    }
    pub(crate) fn own_relay(&mut self, relay: crate::network::relay::Relay) -> io::Result<()> {
        if self.relay.is_some() {
            return Err(io::Error::other("Browser relay already owned"));
        }
        self.relay = Some(relay);
        Ok(())
    }
    fn close_relay(&mut self, budget: Duration) -> io::Result<()> {
        if let Some(relay) = &mut self.relay {
            relay.close(budget)?;
        }
        self.relay = None;
        Ok(())
    }
    pub fn settled_exit(&mut self) -> io::Result<Option<i32>> {
        let exit = self.session.settled_exit()?;
        if exit.is_some() {
            self.close_relay(Duration::from_secs(5))?;
        }
        Ok(exit)
    }
    pub(crate) fn finish_with_status(&mut self, budget: Duration) -> io::Result<Option<i32>> {
        self.finish_observed(budget, Session::settled_exit)
    }
    fn finish_observed(
        &mut self,
        budget: Duration,
        mut observe: impl FnMut(&mut Session) -> io::Result<Option<i32>>,
    ) -> io::Result<Option<i32>> {
        if self.session.tree_record().is_none() {
            return self.finish_inner(budget, observe);
        }
        let started = std::time::Instant::now();
        let result = self.finish_inner(budget, &mut observe);
        if let Some(log) = &self.log {
            log.timing(NativePhase::BrowserSettle, started.elapsed());
        }
        result
    }
    fn finish_inner(
        &mut self,
        budget: Duration,
        mut observe: impl FnMut(&mut Session) -> io::Result<Option<i32>>,
    ) -> io::Result<Option<i32>> {
        self.input.take();
        self.output.take();
        let deadline = std::time::Instant::now()
            .checked_add(budget)
            .ok_or_else(|| io::Error::other("Invalid browser cleanup budget"))?;
        // Reserve time to force and prove cleanup if cooperative EOF does not
        // arrive. Both phases consume this one caller deadline.
        let observation_end = if self.session.check_startup_cancelled().is_err() {
            std::time::Instant::now()
        } else {
            std::time::Instant::now()
                .checked_add(budget / 2)
                .unwrap_or(deadline)
                .min(deadline)
        };
        let mut observation = None;
        while self.session.tree_record().is_some() && std::time::Instant::now() < observation_end {
            match observe(&mut self.session) {
                Ok(None) => thread::sleep(
                    observation_end
                        .saturating_duration_since(std::time::Instant::now())
                        .min(Duration::from_millis(10)),
                ),
                Ok(Some(_)) => break,
                Err(error) => {
                    observation = Some(error);
                    break;
                }
            }
        }
        let cleanup = self
            .session
            .finish_with_status(deadline.saturating_duration_since(std::time::Instant::now()));
        if observation.is_some() && cleanup.is_ok() {
            eprintln!(
                "Browser tree observation failed; native owner subsequently settled the tree"
            );
        }
        let relay_cleanup =
            self.close_relay(deadline.saturating_duration_since(std::time::Instant::now()));
        let code = match (cleanup, relay_cleanup) {
            (Err(tree), Err(relay)) => {
                return Err(io::Error::other(format!(
                    "Browser tree cleanup failed: {tree}; relay cleanup failed: {relay}"
                )));
            }
            (Err(error), _) | (_, Err(error)) => return Err(error),
            (Ok(code), Ok(())) => code,
        };
        join_worker(&mut self.writer, deadline, "input writer")?;
        join_worker(&mut self.reader, deadline, "output reader")?;
        Ok(code)
    }
    pub(crate) fn close(&mut self, budget: Duration) -> io::Result<Option<i32>> {
        let deadline = std::time::Instant::now()
            .checked_add(budget)
            .ok_or_else(|| io::Error::other("Invalid browser close budget"))?;
        let result = self.call("close", Map::new(), budget).and_then(|value| {
            if value["closing"] == true {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Browser adapter close was not confirmed",
                ))
            }
        });
        let cleanup =
            self.finish_with_status(deadline.saturating_duration_since(std::time::Instant::now()));
        match cleanup {
            Err(error) => Err(error),
            Ok(code) => {
                if result.is_err() {
                    eprintln!("Browser close failed; native owner settled its entire tree");
                    // A protocol failure cannot erase a concrete child exit.
                    // Zero/no exit still needs a failed-operation outcome.
                    Ok(Some(code.filter(|code| *code != 0).unwrap_or(-1)))
                } else {
                    Ok(code.or(Some(0)))
                }
            }
        }
    }
    pub fn open(
        &mut self,
        backend: &str,
        options: Map<String, Value>,
        scripts: Vec<String>,
        budget: Duration,
    ) -> io::Result<()> {
        self.open_configured(backend, options, scripts, None, budget)
    }
    pub fn open_configured(
        &mut self,
        backend: &str,
        options: Map<String, Value>,
        scripts: Vec<String>,
        cdp_policy: Option<Value>,
        budget: Duration,
    ) -> io::Result<()> {
        if !["playwright", "patchright", "camoufox", "cloak"].contains(&backend) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Unknown browser backend",
            ));
        }
        self.open_context(backend, options, scripts, cdp_policy, budget)
    }
    pub(crate) fn open_registered(
        &mut self,
        driver: &super::registry::ResolvedDriver,
        options: Map<String, Value>,
        scripts: Vec<String>,
        cdp_policy: Option<Value>,
        budget: Duration,
    ) -> io::Result<()> {
        self.open_context(driver.wire_backend(), options, scripts, cdp_policy, budget)
    }
    fn open_context(
        &mut self,
        backend: &str,
        options: Map<String, Value>,
        scripts: Vec<String>,
        cdp_policy: Option<Value>,
        budget: Duration,
    ) -> io::Result<()> {
        if self.metadata["backends"][backend]["installed"] != true {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("Requested {backend} browser SDK is not installed"),
            ));
        }
        let fields = Map::from_iter([
            ("backend".into(), backend.into()),
            ("options".into(), Value::Object(options)),
            ("init_scripts".into(), json!(scripts)),
            ("cdp_policy".into(), cdp_policy.unwrap_or(Value::Null)),
        ]);
        let value = self.call("open", fields, budget)?;
        if value["opened"] != true || value["backend"] != backend {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Browser adapter did not confirm the requested context",
            ));
        }
        Ok(())
    }
    pub(crate) fn html_snapshot(
        &mut self,
        origin: &str,
        max_bytes: usize,
        budget: Duration,
    ) -> io::Result<Value> {
        let result = self.call(
            "html-snapshot",
            Map::from_iter([
                ("origin".into(), origin.into()),
                ("max_bytes".into(), max_bytes.into()),
            ]),
            budget,
        )?;
        if let Some(error) = result["error"].as_str() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                error.to_owned(),
            ));
        }
        if result["html"]
            .as_str()
            .is_none_or(|html| html.len() > max_bytes)
            || !result["truncated"].is_boolean()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Browser adapter returned an invalid HTML snapshot",
            ));
        }
        Ok(result)
    }

    pub fn call(
        &mut self,
        operation: &str,
        fields: Map<String, Value>,
        budget: Duration,
    ) -> io::Result<Value> {
        let phase = match operation {
            "hello" => Some(NativePhase::BrowserHello),
            "open" => Some(NativePhase::BrowserOpen),
            "cookies-read" => Some(NativePhase::BrowserCookiesRead),
            "close" => Some(NativePhase::BrowserClose),
            _ => None,
        };
        let started = std::time::Instant::now();
        let result = self.call_inner(operation, fields, budget);
        if let (Some(log), Some(phase)) = (&self.log, phase) {
            log.timing(phase, started.elapsed());
        }
        result
    }
    fn call_inner(
        &mut self,
        operation: &str,
        fields: Map<String, Value>,
        budget: Duration,
    ) -> io::Result<Value> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| io::Error::other("Browser adapter request sequence exhausted"))?;
        let bytes = request_bytes(operation, fields, self.sequence)?;
        let deadline = std::time::Instant::now()
            .checked_add(budget)
            .ok_or_else(|| io::Error::other("Browser adapter request budget is invalid"))?;
        let (done, written) = mpsc::sync_channel(1);
        let input = self
            .input
            .as_ref()
            .ok_or_else(|| io::Error::other("Browser adapter input is closed"))?;
        if self.session.child_mut()?.try_wait()?.is_some() {
            self.leader_exited.store(true, Ordering::Release);
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Browser adapter exited before accepting the request",
            ));
        }
        input
            .try_send(PendingWrite {
                bytes,
                answer: done,
            })
            .map_err(|_| io::Error::other("Browser adapter writer is unavailable"))?;
        // A cooperative close may publish its last reply immediately before
        // exiting. Keep its original frame-drain deadline; known death before
        // the close request above still fails promptly without spending it.
        let wait_policy = (
            operation != "close",
            matches!(operation, "hello" | "open" | "navigate"),
        );
        receive_before(
            &written,
            &mut self.session,
            deadline,
            wait_policy,
            &self.leader_exited,
            RpcWait::Write,
        )?;
        let value = receive_before(
            self.output
                .as_ref()
                .ok_or_else(|| io::Error::other("Browser adapter output is closed"))?,
            &mut self.session,
            deadline,
            wait_policy,
            &self.leader_exited,
            RpcWait::Reply,
        )?;
        if value["protocol"].as_u64() != Some(PROTOCOL)
            || value["id"].as_u64() != Some(self.sequence)
            || !value["ok"].is_boolean()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Browser adapter response envelope is invalid",
            ));
        }
        if value["ok"] != true {
            if value["error"]["kind"] == "sdk-cleanup" {
                return Err(io::Error::other(
                    "Browser SDK operation failed; SDK cleanup failed; inspect the sanitized adapter log",
                ));
            }
            if value["error"]["kind"] == "identity-migration" {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Stored Camoufox identity is incompatible with the selected runtime; inspect it with profiles identity show, then explicitly regenerate it with profiles identity regenerate before launching",
                ));
            }
            return Err(io::Error::other(
                "Browser SDK operation failed; inspect the sanitized adapter log",
            ));
        }
        value.get("result").cloned().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "Browser adapter result missing")
        })
    }
    pub fn finish(&mut self, budget: Duration) -> io::Result<()> {
        self.finish_with_status(budget).map(|_| ())
    }
}
impl Drop for Adapter {
    fn drop(&mut self) {
        if let Err(error) = self.finish(Duration::from_secs(2)) {
            eprintln!("Browser adapter cleanup remains unverified: {error}");
            if self.writer.is_some() || self.reader.is_some() {
                let tree = self.session.tree_record().map(|mut record| {
                    record["pidToken"] = record["token"].take();
                    record
                });
                retained_workers()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(RetainedWorkers {
                        reader: self.reader.take(),
                        writer: self.writer.take(),
                        tree,
                    });
            }
        }
    }
}

#[cfg(test)]
#[path = "adapter_tests.rs"]
mod tests;
