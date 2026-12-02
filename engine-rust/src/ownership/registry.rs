use super::{claims, ready::StartupFailed, session::Session};
use crate::storage::{
    dashboard::DashboardStore, locks::SessionLease, paths::safe_id, schedules::ScheduleStore,
};
use crate::{
    browser::{adapter::Adapter, admission},
    models::Profile,
};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Launch,
    Attach,
    ManualWarmup,
    ScheduledWarmup,
    Finite,
}
impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Launch => "launch",
            Self::Attach => "attach",
            Self::ManualWarmup => "manual_warmup",
            Self::ScheduledWarmup => "scheduled_warmup",
            Self::Finite => "finite",
        }
    }
}
#[cfg(test)]
#[path = "attachment_tests.rs"]
mod attachment_tests;
#[path = "background_browser.rs"]
mod background_browser;
#[path = "finite_browser.rs"]
mod finite_browser;
#[path = "registry_startup.rs"]
mod registry_startup;
#[path = "registry_stop.rs"]
mod registry_stop;
use background_browser::Background;
pub use background_browser::retry_retained as retry_retained_background;
use registry_startup::Starting;
pub use registry_stop::retry_retained_sessions;
#[path = "background_registry.rs"]
mod background_registry;
pub use background_registry::BackgroundOptions;
#[cfg(test)]
#[path = "background_tests.rs"]
mod background_tests;

enum Owner {
    Helper(Session),
    Browser(Adapter),
    Background(Background),
}
impl Owner {
    fn settled_exit(&mut self) -> io::Result<Option<i32>> {
        match self {
            Self::Helper(session) => session.settled_exit(),
            Self::Browser(adapter) => adapter.settled_exit(),
            Self::Background(background) => background.settled_exit(),
        }
    }
    fn finish(&mut self, budget: Duration) -> io::Result<Option<i32>> {
        match self {
            Self::Helper(session) => session.finish_with_status(budget),
            Self::Browser(adapter) => adapter.finish_with_status(budget),
            Self::Background(background) => background.finish(budget),
        }
    }
    fn stop(&mut self, budget: Duration) -> io::Result<Option<i32>> {
        match self {
            Self::Helper(session) => session.finish_with_status(budget),
            Self::Browser(adapter) => adapter.close(budget),
            Self::Background(background) => background.finish(budget),
        }
    }
}
static PAGE_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn next_page_generation() -> io::Result<u64> {
    PAGE_GENERATION
        .try_update(
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
            |value| value.checked_add(1),
        )
        .map(|value| value + 1)
        .map_err(|_| io::Error::other("Page session generation exhausted"))
}

struct Entry {
    owner: Owner,
    kind: Kind,
    schedule: Option<String>,
    details: Option<Value>,
    settling: bool,
}
type SharedEntry = Arc<Mutex<Entry>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopResult {
    NotOwned,
    Stopped,
    CancellationPending,
}
/// One server lifetime owns only its own admitted sessions. Foreign claims are
/// observed, never placed in this registry or terminated by it.
pub struct Registry {
    root: PathBuf,
    host: String,
    dashboard: DashboardStore,
    password: Option<String>,
    schedules: ScheduleStore,
    entries: Mutex<BTreeMap<String, SharedEntry>>,
    starts: Mutex<BTreeMap<String, Arc<AtomicBool>>>,
    decisions: Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
    page_operations: Mutex<BTreeSet<String>>,
    closed: Mutex<bool>,
}

struct PageOperationGuard<'a> {
    registry: &'a Registry,
    id: &'a str,
}

impl<'a> PageOperationGuard<'a> {
    fn new(registry: &'a Registry, id: &'a str) -> io::Result<Self> {
        registry
            .page_operations
            .lock()
            .map_err(|_| poisoned())?
            .insert(id.to_owned());
        Ok(Self { registry, id })
    }
}

impl Drop for PageOperationGuard<'_> {
    fn drop(&mut self) {
        self.registry
            .page_operations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(self.id);
    }
}

fn poisoned() -> io::Error {
    io::Error::other("Session registry lock is poisoned; ownership is not free")
}
fn lock_before<T>(mutex: &Mutex<T>, deadline: Instant) -> io::Result<std::sync::MutexGuard<'_, T>> {
    loop {
        match mutex.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(std::sync::TryLockError::Poisoned(_)) => return Err(poisoned()),
            Err(std::sync::TryLockError::WouldBlock) => {}
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Ownership settlement lock exceeded its cleanup budget; retain the owner",
            ));
        }
        std::thread::sleep(remaining.min(Duration::from_millis(5)));
    }
}
fn startup_failure(error: io::Error) -> StartupFailed {
    StartupFailed {
        kind: "failed".into(),
        message: error.to_string(),
    }
}
fn now() -> io::Result<f64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs_f64())
}
impl Registry {
    pub fn new(root: PathBuf, host: String, password: Option<String>) -> io::Result<Self> {
        if host.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Session host identity is missing",
            ));
        }
        Ok(Self {
            dashboard: DashboardStore::new(root.clone(), password.clone()),
            password,
            schedules: ScheduleStore::new(root.clone()),
            root,
            host,
            entries: Mutex::new(BTreeMap::new()),
            starts: Mutex::new(BTreeMap::new()),
            decisions: Mutex::new(BTreeMap::new()),
            page_operations: Mutex::new(BTreeSet::new()),
            closed: Mutex::new(false),
        })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn host(&self) -> &str {
        &self.host
    }
    /// A contended or populated owner table cannot authorize an update. This
    /// observation never waits for a startup decision while holding root IO.
    pub fn update_busy(&self) -> io::Result<bool> {
        let decisions = match self.decisions.try_lock() {
            Ok(decisions) => decisions
                .iter()
                .map(|(id, decision)| (id.clone(), Arc::clone(decision)))
                .collect::<Vec<_>>(),
            Err(std::sync::TryLockError::WouldBlock) => return Ok(true),
            Err(_) => return Err(poisoned()),
        };
        let mut guards = Vec::new();
        for (_, decision) in &decisions {
            match decision.try_lock() {
                Ok(guard) => guards.push(guard),
                Err(std::sync::TryLockError::WouldBlock) => return Ok(true),
                Err(_) => return Err(poisoned()),
            }
        }
        // Existing startup/stop operations own their decision before entries;
        // holding those decisions prevents root-lock inversion during reaping.
        match self.entries.try_lock() {
            Ok(entries) => drop(entries),
            Err(std::sync::TryLockError::WouldBlock) => return Ok(true),
            Err(_) => return Err(poisoned()),
        }
        for (id, _) in &decisions {
            self.reap_one(id)?;
        }
        Ok(!self.entries.lock().map_err(|_| poisoned())?.is_empty())
    }

    fn decision(&self, id: &str) -> io::Result<Arc<Mutex<()>>> {
        safe_id(id).map_err(io::Error::other)?;
        Ok(self
            .decisions
            .lock()
            .map_err(|_| poisoned())?
            .entry(id.into())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone())
    }
    fn finish_metadata(&self, id: &str, entry: &Entry, code: i32, time: f64) {
        if entry.kind == Kind::Finite {
            return;
        }
        // Cleanup is already proved. A damaged/deleted record must not strand
        // another session; failed bookkeeping remains an explicit diagnostic.
        if let Err(error) = self.dashboard.patch(
            id,
            |mut record| {
                record["_last_active"] = time.into();
                Ok((record, Map::new()))
            },
            None,
            Some("preserve"),
            time,
        ) {
            eprintln!("Session activity update failed: {error}");
        }
        if entry.kind == Kind::ScheduledWarmup
            && let Some(schedule) = &entry.schedule
        {
            let outcome = json!({"lastOutcome":if code==0{"ok"}else{"failed"},"lastError":if code==0{Value::Null}else{format!("warm-up exited {code}").into()}});
            if let Err(error) = self
                .schedules
                .record(schedule, outcome.as_object().cloned().unwrap_or_default())
            {
                eprintln!("Session schedule update failed: {error}");
            }
        }
    }
    fn entry(&self, id: &str) -> io::Result<Option<SharedEntry>> {
        Ok(self
            .entries
            .lock()
            .map_err(|_| poisoned())?
            .get(id)
            .cloned())
    }

    fn insert_entry(&self, id: &str, entry: Entry) {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.into(), Arc::new(Mutex::new(entry)));
    }

    fn remove_entry(&self, id: &str) -> io::Result<()> {
        self.entries.lock().map_err(|_| poisoned())?.remove(id);
        Ok(())
    }

    fn reap_one(&self, id: &str) -> io::Result<bool> {
        let Some(entry) = self.entry(id)? else {
            return Ok(false);
        };
        let mut entry = entry.lock().map_err(|_| poisoned())?;
        let Some(code) = entry.owner.settled_exit()? else {
            return Ok(true);
        };
        entry.owner.finish(Duration::from_secs(5))?;
        self.remove_entry(id)?;
        self.finish_metadata(id, &entry, code, now()?);
        Ok(false)
    }

    pub fn running(&self, id: &str) -> io::Result<bool> {
        Ok(self.profile_status(id)? != "stopped")
    }

    fn in_page_operation(&self, id: &str) -> io::Result<bool> {
        Ok(self
            .page_operations
            .lock()
            .map_err(|_| poisoned())?
            .contains(id))
    }

    pub(crate) fn profile_status(&self, id: &str) -> io::Result<&'static str> {
        let decision = self.decision(id)?;
        if let Some(status) = self.startup_status(id)? {
            return Ok(status);
        }
        let _guard = match decision.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(_)) => return Err(poisoned()),
            Err(std::sync::TryLockError::WouldBlock) => {
                if let Some(status) = self.startup_status(id)? {
                    return Ok(status);
                }
                if self.in_page_operation(id)? {
                    return Ok("running");
                }
                return Ok("busy");
            }
        };
        if self.reap_one(id)? {
            let Some(entry) = self.entry(id)? else {
                return Ok("busy");
            };
            return Ok(if entry.lock().map_err(|_| poisoned())?.settling {
                "stopping"
            } else {
                "running"
            });
        }
        match SessionLease::acquire(&SessionLease::path_for(&self.root, id)?) {
            Ok(lease) => drop(lease),
            Err(_) => return Ok("running"),
        }
        Ok(
            if claims::state(&claims::read(&self.root, id), &self.host) == claims::State::Free {
                "stopped"
            } else {
                "running"
            },
        )
    }

    #[doc(hidden)]
    pub fn with_owned_page<T, F: FnOnce(&mut Adapter) -> io::Result<T>>(
        &self,
        id: &str,
        operation: F,
    ) -> io::Result<Result<T, F>> {
        let mut operation = Some(operation);
        let result = self.with_owned_page_details(id, |adapter, _| {
            operation
                .take()
                .ok_or_else(|| io::Error::other("Browser operation already consumed"))?(
                adapter
            )
        })?;
        match result {
            Some(result) => Ok(Ok(result)),
            None => operation
                .map(Err)
                .ok_or_else(|| io::Error::other("Browser operation lost")),
        }
    }

    pub(crate) fn with_owned_page_details<T, F>(
        &self,
        id: &str,
        operation: F,
    ) -> io::Result<Option<T>>
    where
        F: FnOnce(&mut Adapter, Option<&Value>) -> io::Result<T>,
    {
        let decision = self.decision(id)?;
        let _guard = decision.lock().map_err(|_| poisoned())?;
        if *self.closed.lock().map_err(|_| poisoned())? {
            return Err(io::Error::other("Session registry is shutting down"));
        }
        if !self.reap_one(id)? {
            return Ok(None);
        }
        let Some(entry) = self.entry(id)? else {
            return Ok(None);
        };
        let mut entry = entry.lock().map_err(|_| poisoned())?;
        match &mut *entry {
            Entry {
                owner: Owner::Browser(adapter),
                kind: Kind::Launch | Kind::Attach,
                settling: false,
                details,
                ..
            } => {
                let _operation = PageOperationGuard::new(self, id)?;
                operation(adapter, details.as_ref()).map(Some)
            }
            _ => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Profile is busy with a different operation",
            )),
        }
    }

    pub fn owns(&self, id: &str) -> io::Result<bool> {
        if self.is_starting(id)? {
            return Ok(true);
        }
        let Some(entry) = self.entry(id)? else {
            return Ok(false);
        };
        let entry = entry.lock().map_err(|_| poisoned())?;
        Ok(entry.kind != Kind::Finite)
    }

    fn publish_start(
        &self,
        id: &str,
        start: &Starting<'_>,
        entry: Entry,
    ) -> Result<(), StartupFailed> {
        if let Err((error, pending)) = start.promote(entry) {
            if let Some(mut entry) = pending
                && let Err(cleanup) = entry.owner.finish(Duration::from_secs(5))
            {
                entry.settling = true;
                self.insert_entry(id, *entry);
                return Err(StartupFailed {
                    kind: "unsettled".into(),
                    message: format!("{error}; startup cleanup failed: {cleanup}"),
                });
            }
            return Err(start.failure(startup_failure(error)));
        }
        Ok(())
    }

    pub fn spawn(
        &self,
        id: &str,
        command: &mut Command,
        ready: &Path,
        kind: Kind,
        schedule: Option<String>,
        budget: Duration,
    ) -> Result<bool, StartupFailed> {
        let failure = |error: io::Error| StartupFailed {
            kind: if error.kind() == io::ErrorKind::WouldBlock {
                "busy"
            } else {
                "failed"
            }
            .into(),
            message: error.to_string(),
        };
        let decision = self.decision(id).map_err(failure)?;
        let _guard = decision.lock().map_err(|_| failure(poisoned()))?;
        if *self.closed.lock().map_err(|_| failure(poisoned()))? {
            return Err(StartupFailed {
                kind: "failed".into(),
                message: "Session registry is shutting down".into(),
            });
        }
        if self.reap_one(id).map_err(failure)? {
            return Ok(false);
        }
        #[cfg(feature = "test-support")]
        if let Some(result) = super::test_support::before_admit(id) {
            result.map_err(failure)?;
        }
        if *self.closed.lock().map_err(|_| failure(poisoned()))? {
            return Err(StartupFailed {
                kind: "failed".into(),
                message: "Session registry is shutting down".into(),
            });
        }
        let mut session = Session::admit(&self.root, id, &self.host).map_err(failure)?;
        let start = self.begin_start(id).map_err(failure)?;
        start.bind(&mut session);
        let result = session
            .spawn(command, kind.name())
            .map(|_| ())
            .map_err(failure)
            .and_then(|()| session.await_ready(ready, budget));
        if let Err(error) = result {
            if session.tree_record().is_some() {
                self.insert_entry(
                    id,
                    Entry {
                        owner: Owner::Helper(session),
                        kind,
                        schedule,
                        details: None,
                        settling: true,
                    },
                );
                return Err(StartupFailed {
                    kind: "unsettled".into(),
                    message: error.message,
                });
            }
            return Err(start.failure(error));
        }
        self.publish_start(
            id,
            &start,
            Entry {
                owner: Owner::Helper(session),
                kind,
                schedule,
                details: None,
                settling: false,
            },
        )?;
        Ok(true)
    }

    pub fn retain_browser(&self, id: &str, mut adapter: Adapter) -> io::Result<()> {
        let decision = self.decision(id)?;
        let _guard = decision.lock().map_err(|_| poisoned())?;
        if !adapter.belongs_to(&self.root, id, &self.host) {
            adapter.finish(Duration::from_secs(5))?;
            return Err(io::Error::other(
                "Browser adapter belongs to another session",
            ));
        }
        if self.entry(id)?.is_some() {
            adapter.finish(Duration::from_secs(5))?;
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Registry already owns this profile",
            ));
        }
        let closed = self.closed.lock().map_err(|_| poisoned())?;
        self.insert_entry(
            id,
            Entry {
                owner: Owner::Browser(adapter),
                kind: Kind::Launch,
                schedule: None,
                details: None,
                settling: *closed,
            },
        );
        if *closed {
            drop(closed);
            self.stop_locked(id, Instant::now() + Duration::from_secs(5))?;
            return Err(io::Error::other("Session registry is shutting down"));
        }
        Ok(())
    }

    pub fn open_browser(
        &self,
        id: &str,
        requested_name: &str,
        activate: impl FnOnce(Session, Profile) -> Result<Adapter, StartupFailed>,
    ) -> Result<bool, StartupFailed> {
        self.open_browser_kind(id, requested_name, Kind::Launch, |session, profile| {
            activate(session, profile).map(|adapter| (adapter, None))
        })
    }
    pub fn open_browser_kind(
        &self,
        id: &str,
        requested_name: &str,
        kind: Kind,
        activate: impl FnOnce(Session, Profile) -> Result<(Adapter, Option<Value>), StartupFailed>,
    ) -> Result<bool, StartupFailed> {
        let failure = |error: io::Error| StartupFailed {
            kind: "failed".into(),
            message: error.to_string(),
        };
        let decision = self.decision(id).map_err(failure)?;
        let _guard = decision.lock().map_err(|_| failure(poisoned()))?;
        self.open_browser_locked(id, requested_name, kind, activate)
    }

    fn open_browser_locked(
        &self,
        id: &str,
        requested_name: &str,
        kind: Kind,
        activate: impl FnOnce(Session, Profile) -> Result<(Adapter, Option<Value>), StartupFailed>,
    ) -> Result<bool, StartupFailed> {
        let failure = |error: io::Error| StartupFailed {
            kind: "failed".into(),
            message: error.to_string(),
        };
        if *self.closed.lock().map_err(|_| failure(poisoned()))? {
            return Err(failure(io::Error::other(
                "Session registry is shutting down",
            )));
        }
        if self.reap_one(id).map_err(failure)? {
            return Ok(false);
        }
        let (mut session, profile) = admission::current(
            &self.root,
            id,
            requested_name,
            &self.host,
            self.password.as_deref(),
            now().map_err(failure)?,
        )?;
        let start = self.begin_start(id).map_err(failure)?;
        start.bind(&mut session);
        let (mut adapter, details) =
            activate(session, profile).map_err(|error| start.failure(error))?;
        if !adapter.belongs_to(&self.root, id, &self.host) {
            adapter.finish(Duration::from_secs(5)).map_err(failure)?;
            return Err(failure(io::Error::other(
                "Browser adapter belongs to another session",
            )));
        }
        self.publish_start(
            id,
            &start,
            Entry {
                owner: Owner::Browser(adapter),
                kind,
                schedule: None,
                details,
                settling: false,
            },
        )?;
        Ok(true)
    }

    pub fn attached(&self, id: &str) -> io::Result<Option<Value>> {
        let decision = self.decision(id)?;
        let _guard = decision.lock().map_err(|_| poisoned())?;
        if !self.reap_one(id)? {
            return Ok(None);
        }
        let Some(entry) = self.entry(id)? else {
            return Ok(None);
        };
        let entry = entry.lock().map_err(|_| poisoned())?;
        if entry.kind == Kind::Attach && !entry.settling {
            Ok(entry.details.clone())
        } else {
            Ok(None)
        }
    }

    /// Keep the attachment in startup until its DevTools endpoint is ready.
    pub fn open_attachment(
        &self,
        id: &str,
        requested_name: &str,
        activate: impl FnOnce(Session, Profile) -> Result<Adapter, StartupFailed>,
        observe: impl FnOnce() -> io::Result<Value>,
    ) -> Result<Option<Value>, StartupFailed> {
        let decision = self.decision(id).map_err(startup_failure)?;
        let _guard = decision.lock().map_err(|_| startup_failure(poisoned()))?;
        let mut details = None;
        self.open_browser_locked(id, requested_name, Kind::Attach, |session, profile| {
            let mut adapter = activate(session, profile)?;
            match observe() {
                Ok(value) => {
                    details = Some(value.clone());
                    Ok((adapter, Some(value)))
                }
                Err(error) => {
                    if let Err(cleanup) = adapter.close(Duration::from_secs(10)) {
                        self.insert_entry(
                            id,
                            Entry {
                                owner: Owner::Browser(adapter),
                                kind: Kind::Attach,
                                schedule: None,
                                details: None,
                                settling: true,
                            },
                        );
                        return Err(StartupFailed {
                            kind: "unsettled".into(),
                            message: format!("{error}; attachment cleanup failed: {cleanup}"),
                        });
                    }
                    Err(startup_failure(error))
                }
            }
        })?;
        Ok(details)
    }

    pub fn reap(&self) -> io::Result<()> {
        let ids = self
            .entries
            .lock()
            .map_err(|_| poisoned())?
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        for id in ids {
            let decision = self.decision(&id)?;
            let _guard = decision.lock().map_err(|_| poisoned())?;
            self.reap_one(&id)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_page_operation_keeps_profile_running_while_decision_is_locked() -> io::Result<()> {
        let registry = Registry::new(PathBuf::new(), "fixture-host".into(), None)?;
        let decision = registry.decision("active")?;
        let _decision = decision.lock().map_err(|_| poisoned())?;
        assert_eq!(registry.profile_status("active")?, "busy");
        {
            let _operation = PageOperationGuard::new(&registry, "active")?;
            assert_eq!(registry.profile_status("active")?, "running");
        }
        assert_eq!(registry.profile_status("active")?, "busy");
        Ok(())
    }
}
