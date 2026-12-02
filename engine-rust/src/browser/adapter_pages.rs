use super::{Adapter, Value};
use crate::browser::owned_pages::{Failure, OwnedPageRef};
use serde_json::{Map, json};
use std::{io, time::Duration};

impl Adapter {
    pub(crate) fn list_pages(&mut self) -> io::Result<Value> {
        let response = self.call("list-pages", Map::new(), Duration::from_secs(5))?;
        let pages: Vec<OwnedPageRef> =
            serde_json::from_value(response["pages"].clone()).map_err(io::Error::other)?;
        let mut unique = std::collections::BTreeSet::new();
        if pages.len() > 64
            || pages.iter().any(|page| {
                page.profile_id != self.pages.profile_id
                    || page.session_generation != self.pages.session_generation
                    || self.pages.check_ref(&page.page_ref).is_err()
                    || !unique.insert(&page.page_ref)
                    || page.title.len() > 512
                    || crate::integrations::worker_protocol::parse_origin(&page.origin).is_err()
            })
        {
            return Err(Failure::RuntimeInvalid.io());
        }
        Ok(
            json!({"profile_id":self.pages.profile_id,"session_generation":self.pages.session_generation,"pages":pages}),
        )
    }

    pub(crate) fn html_snapshot(
        &mut self,
        origin: &str,
        reference: Option<&str>,
        max_bytes: usize,
        budget: Duration,
        cdp: bool,
    ) -> io::Result<Value> {
        if let Some(reference) = reference {
            self.pages.check_ref(reference).map_err(Failure::io)?;
        }
        let mut result = self.call(
            if cdp {
                "selected-page-target"
            } else {
                "html-snapshot"
            },
            Map::from_iter([
                ("origin".into(), origin.into()),
                ("max_bytes".into(), max_bytes.into()),
                ("page_ref".into(), json!(reference)),
            ]),
            budget,
        )?;
        if !result["failure_code"].is_null() {
            let failure: Failure =
                serde_json::from_value(result["failure_code"].take()).map_err(io::Error::other)?;
            return Err(failure.io());
        }
        let valid_payload = if cdp {
            result["target_id"].as_str().is_some_and(|id| {
                !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric())
            })
        } else {
            result["html"]
                .as_str()
                .is_some_and(|html| html.len() <= max_bytes)
                && result["truncated"].is_boolean()
        };
        if !valid_payload
            || result["page_ref"].as_str().is_none_or(|id| {
                self.pages.check_ref(id).is_err()
                    || reference.is_some_and(|requested| requested != id)
            })
        {
            return Err(Failure::RuntimeInvalid.io());
        }
        result["session_generation"] = self.pages.session_generation.into();
        Ok(result)
    }

    pub(crate) fn verify_page_scope(&self, reference: &str) -> io::Result<()> {
        self.pages.check_ref(reference).map_err(Failure::io)
    }

    pub(crate) fn supports_cdp(&self) -> bool {
        matches!(self.backend.as_str(), "playwright" | "patchright" | "cloak")
    }
}
