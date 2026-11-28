use super::{Registry, SharedEntry, StopResult, lock_before, now, poisoned};
use std::{
    io,
    time::{Duration, Instant},
};

impl Registry {
    pub fn stop_with_status(&self, id: &str, budget: Duration) -> io::Result<StopResult> {
        let deadline = Instant::now()
            .checked_add(budget)
            .ok_or_else(|| io::Error::other("Invalid registry cleanup budget"))?;
        let decision = self.decision(id)?;
        loop {
            if self.request_start_cancellation(id)? {
                return Ok(StopResult::CancellationPending);
            }
            match decision.try_lock() {
                Ok(_guard) => return self.stop_locked(id, deadline),
                Err(std::sync::TryLockError::Poisoned(_)) => return Err(poisoned()),
                Err(std::sync::TryLockError::WouldBlock) => {}
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Profile operation did not settle within the cleanup budget",
                ));
            }
            std::thread::sleep(remaining.min(Duration::from_millis(5)));
        }
    }

    pub fn stop(&self, id: &str, budget: Duration) -> io::Result<bool> {
        match self.stop_with_status(id, budget)? {
            StopResult::NotOwned => Ok(false),
            StopResult::Stopped => Ok(true),
            StopResult::CancellationPending => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Browser startup cancellation is pending",
            )),
        }
    }

    pub(super) fn stop_locked(&self, id: &str, deadline: Instant) -> io::Result<StopResult> {
        let Some(entry) = self.entry(id)? else {
            return Ok(StopResult::NotOwned);
        };
        let mut entry = lock_before(&entry, deadline)?;
        entry.settling = true;
        let code = entry
            .owner
            .stop(deadline.saturating_duration_since(Instant::now()))?
            .unwrap_or(-1);
        self.remove_entry(id)?;
        self.finish_metadata(id, &entry, code, now()?);
        Ok(StopResult::Stopped)
    }
    pub fn shutdown(&self, budget: Duration) -> Vec<(String, String)> {
        let mut failed = Vec::new();
        let Some(deadline) = Instant::now().checked_add(budget) else {
            return vec![(String::new(), "Invalid registry cleanup budget".into())];
        };
        match lock_before(&self.closed, deadline) {
            Ok(mut closed) => *closed = true,
            Err(error) => return vec![(String::new(), error.to_string())],
        }
        // Include in-flight admissions, not just already-ready entries. Their
        // per-profile decision lock makes shutdown wait for readiness cleanup.
        let ids = match lock_before(&self.decisions, deadline) {
            Ok(decisions) => decisions.keys().cloned().collect::<Vec<_>>(),
            Err(error) => return vec![(String::new(), error.to_string())],
        };
        for id in ids {
            let result = self.request_start_cancellation(&id).and_then(|_| {
                let decision = self.decision(&id)?;
                let _guard = lock_before(&decision, deadline)?;
                self.stop_locked(&id, deadline)
            });
            if let Err(error) = result {
                failed.push((id, error.to_string()));
            }
        }
        failed
    }
}
fn retained_entries() -> &'static std::sync::Mutex<Vec<SharedEntry>> {
    static OWNERS: std::sync::OnceLock<std::sync::Mutex<Vec<SharedEntry>>> =
        std::sync::OnceLock::new();
    OWNERS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}
impl Drop for Registry {
    fn drop(&mut self) {
        let failed = self.shutdown(Duration::from_secs(2));
        if !failed.is_empty() {
            eprintln!(
                "Session registry retains {} unsettled owned tree(s)",
                failed.len()
            );
            let entries = self
                .entries
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            retained_entries()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend(std::mem::take(entries).into_values());
        }
    }
}
pub fn retry_retained_sessions(budget: Duration) -> Vec<String> {
    let entries = std::mem::take(
        &mut *retained_entries()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    let deadline = std::time::Instant::now()
        .checked_add(budget)
        .unwrap_or_else(std::time::Instant::now);
    let mut pending = Vec::new();
    let mut failures = Vec::new();
    for entry in entries {
        let result = lock_before(&entry, deadline).and_then(|mut entry| {
            entry
                .owner
                .stop(deadline.saturating_duration_since(Instant::now()))
        });
        if let Err(error) = result {
            failures.push(error.to_string());
            pending.push(entry);
        }
    }
    retained_entries()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .extend(pending);
    failures
}
