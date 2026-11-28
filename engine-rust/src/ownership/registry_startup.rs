use super::{Entry, Registry, Session, StartupFailed, poisoned};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(super) struct Starting<'a> {
    registry: &'a Registry,
    id: &'a str,
    cancel: Arc<AtomicBool>,
}

impl Registry {
    pub(super) fn begin_start<'a>(&'a self, id: &'a str) -> io::Result<Starting<'a>> {
        let closed = self.closed.lock().map_err(|_| poisoned())?;
        if *closed {
            return Err(io::Error::other("Session registry is shutting down"));
        }
        let mut starts = self.starts.lock().map_err(|_| poisoned())?;
        if starts.contains_key(id) {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Profile startup is already pending",
            ));
        }
        let cancel = Arc::new(AtomicBool::new(false));
        starts.insert(id.into(), Arc::clone(&cancel));
        Ok(Starting {
            registry: self,
            id,
            cancel,
        })
    }

    pub fn request_start_cancellation(&self, id: &str) -> io::Result<bool> {
        let starts = self.starts.lock().map_err(|_| poisoned())?;
        if let Some(cancel) = starts.get(id) {
            cancel.store(true, Ordering::Release);
            return Ok(true);
        }
        Ok(false)
    }

    pub fn is_starting(&self, id: &str) -> io::Result<bool> {
        Ok(self.startup_status(id)?.is_some())
    }

    pub(crate) fn startup_status(&self, id: &str) -> io::Result<Option<&'static str>> {
        let starts = self.starts.lock().map_err(|_| poisoned())?;
        Ok(starts.get(id).map(|cancel| {
            if cancel.load(Ordering::Acquire) {
                "stopping"
            } else {
                "starting"
            }
        }))
    }
}

impl Starting<'_> {
    pub(super) fn bind(&self, session: &mut Session) {
        session.bind_startup(Arc::clone(&self.cancel));
    }

    pub(super) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    pub(super) fn failure(&self, fallback: StartupFailed) -> StartupFailed {
        if self.cancelled() && fallback.kind != "unsettled" {
            StartupFailed {
                kind: "cancelled".into(),
                message: "Browser startup cancelled".into(),
            }
        } else {
            fallback
        }
    }

    pub(super) fn complete(&self) -> io::Result<bool> {
        let mut starts = self.registry.starts.lock().map_err(|_| poisoned())?;
        if self.cancelled() {
            return Ok(false);
        }
        starts.remove(self.id);
        Ok(true)
    }

    /// Serialize the readiness transition with cancellation, never with cleanup.
    pub(super) fn promote(&self, entry: Entry) -> Result<(), (io::Error, Option<Box<Entry>>)> {
        let mut entry = Some(entry);
        let mut publish = || -> io::Result<()> {
            let closed = self.registry.closed.lock().map_err(|_| poisoned())?;
            let mut starts = self.registry.starts.lock().map_err(|_| poisoned())?;
            if self.cancelled() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "Browser startup cancelled",
                ));
            }
            if *closed {
                return Err(io::Error::other("Session registry is shutting down"));
            }
            let mut entries = self.registry.entries.lock().map_err(|_| poisoned())?;
            if entries.contains_key(self.id) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Registry already owns this profile",
                ));
            }
            let owner = entry
                .take()
                .ok_or_else(|| io::Error::other("Startup owner missing"))?;
            entries.insert(self.id.into(), Arc::new(std::sync::Mutex::new(owner)));
            starts.remove(self.id);
            Ok(())
        };
        publish().map_err(|error| (error, entry.map(Box::new)))
    }
}

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        self.registry
            .starts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(self.id);
    }
}
