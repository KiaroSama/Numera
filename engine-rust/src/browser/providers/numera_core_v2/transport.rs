use super::{CoreV2Cancellation, CoreV2Capabilities, CoreV2LaunchPlan, CoreV2Recovery};
use std::io;

/// The paired Core runtime owns this transport. Legacy browser drivers do not implement it.
pub trait CoreV2Transport {
    type Session;

    fn capabilities(&self) -> CoreV2Capabilities;
    fn launch(&self, plan: &CoreV2LaunchPlan) -> io::Result<Self::Session>;
    fn cancel(&self, request: &CoreV2Cancellation) -> io::Result<()>;
    fn recover(&self, request: &CoreV2Recovery) -> io::Result<Self::Session>;
}
