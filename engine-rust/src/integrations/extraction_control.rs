//! Cancellation is scoped to a live extraction in the same Manager service.
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

type Key = (PathBuf, String);
type Controls = HashMap<Key, Weak<AtomicBool>>;
static CONTROLS: OnceLock<Mutex<Controls>> = OnceLock::new();

fn controls() -> io::Result<std::sync::MutexGuard<'static, Controls>> {
    CONTROLS
        .get_or_init(Mutex::default)
        .lock()
        .map_err(|_| io::Error::other("Extraction cancellation registry is unavailable"))
}

pub(crate) struct Control {
    key: Key,
    cancelled: Arc<AtomicBool>,
}

impl Control {
    pub(crate) fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        if let Ok(mut entries) = controls()
            && entries
                .get(&self.key)
                .and_then(Weak::upgrade)
                .is_some_and(|current| Arc::ptr_eq(&current, &self.cancelled))
        {
            entries.remove(&self.key);
        }
    }
}

pub(crate) fn start(root: &Path, id: &str) -> io::Result<Control> {
    crate::storage::paths::safe_id(id).map_err(io::Error::other)?;
    let key = (root.to_owned(), id.to_owned());
    let mut entries = controls()?;
    if entries.get(&key).and_then(Weak::upgrade).is_some() {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "An extraction with this job ID is already running",
        ));
    }
    let cancelled = Arc::new(AtomicBool::new(false));
    entries.insert(key.clone(), Arc::downgrade(&cancelled));
    Ok(Control { key, cancelled })
}

pub(crate) fn cancel(root: &Path, id: &str) -> io::Result<()> {
    crate::storage::paths::safe_id(id)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Invalid extraction job ID"))?;
    let flag = controls()?
        .get(&(root.to_owned(), id.to_owned()))
        .and_then(Weak::upgrade)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Extraction is not active in this service",
            )
        })?;
    flag.store(true, Ordering::Release);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_is_scoped_repeatable_and_does_not_poison_reused_ids() -> io::Result<()> {
        let root = crate::common::TempDirectory::new("extraction-cancel")?;
        let first = start(root.path(), "first")?;
        let second = start(root.path(), "second")?;
        assert!(start(root.path(), "first").is_err());
        assert!(cancel(&root.path().join("other-root"), "first").is_err());
        cancel(root.path(), "first")?;
        cancel(root.path(), "first")?;
        assert!(first.cancelled());
        assert!(!second.cancelled());
        drop(first);
        assert_eq!(
            cancel(root.path(), "first")
                .expect_err("Settled extraction is not cancellable")
                .kind(),
            io::ErrorKind::NotFound
        );
        let reused = start(root.path(), "first")?;
        assert!(!reused.cancelled());
        drop((reused, second));
        root.cleanup()
    }
}
