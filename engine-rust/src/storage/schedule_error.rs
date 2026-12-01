//! Stable typed schedule failures shared by storage and public error projection.
use std::path::PathBuf;

#[derive(Debug)]
pub enum ScheduleStoreError {
    Corrupted { path: PathBuf, reason: String },
}
impl std::fmt::Display for ScheduleStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Corrupted { path, reason } => write!(
                f,
                "Schedule file {path:?} is corrupted: {reason}; nothing was written"
            ),
        }
    }
}
impl std::error::Error for ScheduleStoreError {}
