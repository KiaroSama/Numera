use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fmt, io};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Scope {
    pub(super) profile_id: String,
    pub(super) session_generation: u64,
    nonce: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OwnedPageRef {
    pub(super) page_ref: String,
    pub(super) profile_id: String,
    pub(super) session_generation: u64,
    pub(super) origin: String,
    pub(super) title: String,
    pub(super) active: bool,
}

impl Scope {
    pub(super) fn new(profile_id: &str) -> io::Result<Self> {
        Ok(Self {
            profile_id: profile_id.into(),
            session_generation: crate::ownership::registry::next_page_generation()?,
            nonce: crate::integrations::id()?,
        })
    }

    pub(super) fn wire(&self) -> serde_json::Value {
        serde_json::json!(self)
    }

    fn tag(&self, data: &str) -> String {
        Sha256::digest([self.nonce.as_bytes(), b"\0", data.as_bytes()].concat())
            .iter()
            .take(16)
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    #[cfg(any(feature = "native-browser", test))]
    pub(super) fn page_ref(&self, guid: &str) -> String {
        format!(
            "p-{}-{}-{}",
            self.session_generation,
            self.tag(&self.profile_id),
            self.tag(guid)
        )
    }

    pub(super) fn check_ref(&self, reference: &str) -> Result<(), Failure> {
        if !valid_ref(reference) {
            return Err(Failure::PageStale);
        }
        let prefix = format!("p-{}-", self.session_generation);
        let tail = reference
            .strip_prefix(&prefix)
            .ok_or(Failure::SessionStale)?;
        if !tail.starts_with(&format!("{}-", self.tag(&self.profile_id))) {
            return Err(Failure::PageUnauthorized);
        }
        Ok(())
    }
}

pub(crate) fn valid_ref(reference: &str) -> bool {
    if reference.len() > 87 {
        return false;
    }
    let hex = |s: &str| {
        s.len() == 32
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    let mut parts = reference.split('-');
    matches!((parts.next(), parts.next(), parts.next(), parts.next(), parts.next()),
        (Some("p"), Some(generation), Some(profile), Some(page), None)
        if generation.parse::<u64>().is_ok_and(|n| n > 0) && hex(profile) && hex(page))
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    SessionMissing,
    SessionStale,
    OriginDenied,
    HttpPolicyDenied,
    HttpFetchFailed,
    RuntimeInvalid,
    Timeout,
    ProfileBusy,
    PageClosed,
    PageStale,
    PageUnauthorized,
    PageAmbiguous,
    PageNotFound,
    CdpUnsupported,
    CdpUnavailable,
    CdpRuntimeMissing,
}

impl Failure {
    pub(crate) fn io(self) -> io::Error {
        let kind = match self {
            Self::SessionMissing | Self::ProfileBusy => io::ErrorKind::WouldBlock,
            Self::Timeout => io::ErrorKind::TimedOut,
            Self::HttpPolicyDenied => io::ErrorKind::PermissionDenied,
            Self::HttpFetchFailed => io::ErrorKind::Other,
            _ => io::ErrorKind::InvalidInput,
        };
        io::Error::new(kind, self)
    }

    pub(crate) fn from_io(error: &io::Error) -> Self {
        error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<Self>())
            .copied()
            .unwrap_or_else(|| match error.kind() {
                io::ErrorKind::TimedOut => Self::Timeout,
                io::ErrorKind::WouldBlock => Self::ProfileBusy,
                _ => Self::RuntimeInvalid,
            })
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::SessionMissing => "Open the profile in this service before extracting its pages",
            Self::SessionStale => "The page reference belongs to an earlier or different session",
            Self::OriginDenied => "The page is outside the authorized origin",
            Self::HttpPolicyDenied => "Isolated HTTP requires a public, unicast destination",
            Self::HttpFetchFailed => "Isolated HTTP could not retrieve a successful UTF-8 response",
            Self::RuntimeInvalid => "The extraction runtime returned no trustworthy result",
            Self::Timeout => "The extraction deadline expired",
            Self::ProfileBusy => "The profile is busy with another operation",
            Self::PageClosed => "The selected page is no longer open",
            Self::PageStale => "The page reference is invalid",
            Self::PageUnauthorized => "The page reference does not belong to this profile",
            Self::PageAmbiguous => "Multiple live pages match the origin; choose a page reference",
            Self::PageNotFound => "No live page matches the authorized origin",
            Self::CdpUnsupported => "cdp_attach is supported only for Chromium-based engines (playwright, patchright, cloak); Camoufox/Firefox remain parser_only",
            Self::CdpUnavailable => "The running profile has no verified local CDP endpoint; start it with Attach",
            Self::CdpRuntimeMissing => "This Scrapling runtime does not provide RemoteSession",
        })
    }
}
impl std::error::Error for Failure {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_reference_is_scoped_to_a_single_generation() -> io::Result<()> {
        let first = Scope::new("fixture")?;
        let second = Scope::new("fixture")?;
        assert!(first.session_generation < second.session_generation);
        let reference = first.page_ref("raw-sdk-guid");
        assert!(!reference.contains("raw-sdk-guid"));
        assert_eq!(first.check_ref(&reference), Ok(()));
        assert_eq!(second.check_ref(&reference), Err(Failure::SessionStale));
        assert_ne!(first.page_ref("other-sdk-guid"), reference);
        Ok(())
    }
}
