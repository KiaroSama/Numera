pub use crate::browser::owned_pages::Failure;
use serde::{Deserialize, Serialize};
use std::io;

pub const SCHEMA_VERSION: u8 = 1;
pub const MAX_HTML: usize = 128 * 1024;
pub const MAX_OUTPUT: usize = 32 * 1024;
pub const MAX_DEADLINE_MS: u64 = 30_000;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtractMode {
    #[default]
    #[serde(rename = "owned_html", alias = "page_html", alias = "page_snapshot")]
    PageHtml,
    #[serde(rename = "isolated_http", alias = "http_isolated")]
    HttpIsolated,
    CdpAttach,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtractRequest {
    #[serde(default = "version")]
    pub schema_version: u8,
    pub job_id: Option<String>,
    pub profile_id: Option<String>,
    pub page_ref: Option<String>,
    pub new_context: Option<bool>,
    pub base_url: Option<String>,
    #[serde(default)]
    pub extract_links: bool,
    #[serde(default)]
    pub adaptive: bool,
    #[serde(default)]
    pub mode: ExtractMode,
    pub origin: String,
    pub url: Option<String>,
    pub selector: Option<String>,
    #[serde(default)]
    pub selectors: Vec<String>,
    #[serde(default = "bytes")]
    pub max_bytes: usize,
    #[serde(default = "deadline")]
    pub deadline_ms: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtractStatus {
    Succeeded,
    InvalidSelector,
    Unavailable,
    Failed,
    Cancelled,
    OutcomeUnknown,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExtractResult {
    pub schema_version: u8,
    pub job_id: String,
    pub status: ExtractStatus,
    pub rows: Vec<Vec<String>>,
    pub warnings: Vec<String>,
    pub truncated: bool,
    pub runtime_version: Option<String>,
    #[serde(default)]
    pub runtime_generation: Option<String>,
    #[serde(default)]
    pub page_ref: Option<String>,
    #[serde(default)]
    pub session_generation: Option<u64>,
    #[serde(default)]
    pub links: Vec<String>,
    #[serde(default)]
    pub failure_code: Option<Failure>,
}

#[derive(Serialize)]
pub(super) struct ParserRequest<'a> {
    pub schema_version: u8,
    pub job_id: &'a str,
    pub html_snapshot: &'a str,
    pub base_url: Option<&'a str>,
    pub extract_links: bool,
    pub adaptive: bool,
    pub cdp: Option<CdpRequest<'a>>,
    pub selectors: &'a [String],
    pub max_bytes: usize,
    pub truncated: bool,
}

#[derive(Serialize)]
pub(super) struct CdpRequest<'a> {
    pub endpoint: &'a str,
    pub origin: &'a str,
    pub target: &'a str,
    pub new_context: bool,
    pub html_limit: usize,
}

const fn version() -> u8 {
    SCHEMA_VERSION
}
const fn bytes() -> usize {
    MAX_HTML
}
const fn deadline() -> u64 {
    10_000
}

impl ExtractRequest {
    #[doc(hidden)]
    pub fn validate(&mut self) -> io::Result<reqwest::Url> {
        if let Some(selector) = self.selector.take() {
            if !self.selectors.is_empty() {
                return Err(invalid("Use selector or selectors, not both"));
            }
            self.selectors.push(selector);
        }
        if self.schema_version != SCHEMA_VERSION
            || !(1..=MAX_HTML).contains(&self.max_bytes)
            || !(1..=MAX_DEADLINE_MS).contains(&self.deadline_ms)
            || !(1..=8).contains(&self.selectors.len())
            || self
                .selectors
                .iter()
                .any(|s| s.trim().is_empty() || s.len() > 512 || s.contains('\0'))
            || self
                .job_id
                .as_deref()
                .is_some_and(|id| crate::storage::paths::safe_id(id).is_err())
        {
            return Err(invalid(
                "Invalid extraction version, job ID, selectors, size limit or deadline",
            ));
        }
        let origin = parse_origin(&self.origin)?;
        if self.new_context == Some(true) && self.mode != ExtractMode::CdpAttach
            || self.page_ref.is_some() && self.mode == ExtractMode::HttpIsolated
        {
            return Err(invalid("These options require an owned browser page"));
        }
        if self
            .base_url
            .as_deref()
            .is_some_and(|text| safe_base_url(text, &origin).is_none())
        {
            return Err(invalid("The base URL must belong to the authorized origin"));
        }
        match self.mode {
            ExtractMode::PageHtml | ExtractMode::CdpAttach
                if self.url.is_some()
                    || self
                        .profile_id
                        .as_deref()
                        .is_none_or(|id| crate::storage::paths::safe_id(id).is_err()) =>
            {
                Err(invalid(
                    "Page extraction requires a profile ID and cannot navigate",
                ))
            }
            ExtractMode::HttpIsolated if self.profile_id.is_some() || self.url.is_none() => Err(
                invalid("Isolated HTTP requires a URL and cannot use a browser profile"),
            ),
            _ => Ok(origin),
        }
    }
}

pub(super) fn safe_base_url(text: &str, origin: &reqwest::Url) -> Option<reqwest::Url> {
    let mut url = reqwest::Url::parse(text).ok()?;
    if url.origin() != origin.origin() || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

#[doc(hidden)]
pub fn parse_origin(text: &str) -> io::Result<reqwest::Url> {
    let origin =
        reqwest::Url::parse(text).map_err(|_| invalid("Use an explicit HTTP(S) origin"))?;
    if !matches!(origin.scheme(), "http" | "https")
        || origin.host().is_none()
        || !origin.username().is_empty()
        || origin.password().is_some()
        || origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
    {
        return Err(invalid(
            "Use an HTTP(S) origin without credentials, a path, or a query",
        ));
    }
    Ok(origin)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
