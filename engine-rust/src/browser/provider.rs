use super::registry::OptionsFamily;
use crate::models::Profile;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io, sync::Arc};

pub type EngineError = io::Error;

pub(crate) fn disables_chromium_sandbox(arg: &str) -> bool {
    arg.split_once('=').map_or(arg, |(switch, _)| switch) == "--no-sandbox"
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum FieldSupport {
    Applied,
    Partial { reason: String },
    Unsupported { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendCapabilityReport {
    pub engine_family: String,
    pub requested_os: String,
    pub requested_mobile: bool,
    pub effective_os: Option<String>,
    pub fields: BTreeMap<String, FieldSupport>,
    pub compatible: bool,
    pub migration_status: MigrationStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrationStatus {
    Current,
    RequiresMigration,
}

#[derive(Debug)]
pub struct UnsupportedBackend(pub BackendCapabilityReport);

impl std::fmt::Display for UnsupportedBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Camoufox requires a Windows, macOS, or Linux desktop profile")
    }
}
impl std::error::Error for UnsupportedBackend {}

pub fn backend_capability_report(
    profile: &Profile,
    backend: &str,
) -> io::Result<BackendCapabilityReport> {
    let family = OptionsFamily::builtin(backend)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Unknown engine"))?;
    let fp = &profile.fingerprint;
    let firefox = family == OptionsFamily::Camoufox;
    let supported_os = matches!(fp.os.as_str(), "windows" | "macos" | "linux");
    let compatible = !firefox || (supported_os && !fp.is_mobile);
    let partial = |reason: &str| FieldSupport::Partial {
        reason: reason.into(),
    };
    let unsupported = |reason: &str| FieldSupport::Unsupported {
        reason: reason.into(),
    };
    let os_support = if !compatible {
        unsupported("Camoufox generates desktop identities only")
    } else if family == OptionsFamily::Cloak {
        partial("Cloak selects its fingerprint platform independently of the requested OS")
    } else if !firefox {
        partial("Chromium projects device settings; it does not change the engine or host OS")
    } else {
        FieldSupport::Applied
    };
    let fields = [
        ("os", os_support),
        (
            "device",
            if !compatible {
                unsupported("Camoufox does not emulate mobile devices")
            } else if firefox {
                partial("Camoufox generates its own desktop hardware and screen")
            } else if family == OptionsFamily::Cloak {
                partial(
                    "Cloak uses the requested viewport but does not apply mobile or touch settings",
                )
            } else {
                FieldSupport::Applied
            },
        ),
        (
            "user_agent",
            if firefox {
                partial("Camoufox generates a Firefox user agent for the requested desktop OS")
            } else {
                FieldSupport::Applied
            },
        ),
        (
            "locale",
            if firefox {
                partial("Camoufox resolves locale using its own configuration and optional GeoIP")
            } else {
                FieldSupport::Applied
            },
        ),
        (
            "timezone",
            if firefox {
                partial("Camoufox resolves timezone from its own locale and GeoIP configuration")
            } else {
                FieldSupport::Applied
            },
        ),
    ]
    .into_iter()
    .map(|(key, support)| (key.into(), support))
    .collect();
    Ok(BackendCapabilityReport {
        engine_family: if firefox { "firefox" } else { "chromium" }.into(),
        requested_os: fp.os.clone(),
        requested_mobile: fp.is_mobile,
        effective_os: (compatible && family != OptionsFamily::Cloak).then(|| fp.os.clone()),
        fields,
        compatible,
        migration_status: if compatible {
            MigrationStatus::Current
        } else {
            MigrationStatus::RequiresMigration
        },
    })
}

pub fn validate_backend(profile: &Profile, backend: &str) -> io::Result<BackendCapabilityReport> {
    let report = backend_capability_report(profile, backend)?;
    if !report.compatible {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            UnsupportedBackend(report),
        ));
    }
    Ok(report)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineCapabilities {
    pub cdp: bool,
    pub stealth: bool,
    pub persistent_context: bool,
    pub auto_update: bool,
    pub custom_core: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoreUpdateStatus {
    Unsupported,
    Current { version: String },
    Available { version: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreUpdateReceipt {
    pub version: String,
    pub cleaned_old: bool,
}

pub trait BrowserEngineProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn capabilities(&self) -> EngineCapabilities;
    fn check_update(&self) -> Result<CoreUpdateStatus, EngineError>;
    fn apply_update(&self, clean_old: bool) -> Result<CoreUpdateReceipt, EngineError>;
}

pub(super) const BUILTINS: [(&str, &str, OptionsFamily); 4] = [
    ("playwright", "Playwright", OptionsFamily::Chromium),
    ("patchright", "Patchright", OptionsFamily::Chromium),
    ("camoufox", "Camoufox", OptionsFamily::Camoufox),
    ("cloak", "Cloak", OptionsFamily::Cloak),
];

struct Builtin(&'static str, &'static str, OptionsFamily);

impl BrowserEngineProvider for Builtin {
    fn id(&self) -> &'static str {
        self.0
    }
    fn display_name(&self) -> &'static str {
        self.1
    }
    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            cdp: self.2 != OptionsFamily::Camoufox,
            stealth: self.0 != "playwright",
            persistent_context: true,
            ..EngineCapabilities::default()
        }
    }
    fn check_update(&self) -> Result<CoreUpdateStatus, EngineError> {
        Ok(CoreUpdateStatus::Unsupported)
    }
    fn apply_update(&self, _: bool) -> Result<CoreUpdateReceipt, EngineError> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Provider updates are not managed by this adapter",
        ))
    }
}

pub struct ProviderRegistry(BTreeMap<&'static str, Arc<dyn BrowserEngineProvider>>);

impl Default for ProviderRegistry {
    fn default() -> Self {
        let mut registry = Self(BTreeMap::new());
        for (id, name, family) in BUILTINS {
            registry.register(Arc::new(Builtin(id, name, family)));
        }
        registry
    }
}

impl ProviderRegistry {
    pub fn register(
        &mut self,
        provider: Arc<dyn BrowserEngineProvider>,
    ) -> Option<Arc<dyn BrowserEngineProvider>> {
        self.0.insert(provider.id(), provider)
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn BrowserEngineProvider>> {
        self.0.get(id).cloned()
    }

    pub fn list(&self) -> Vec<Arc<dyn BrowserEngineProvider>> {
        self.0.values().cloned().collect()
    }

    /// Replace an existing engine slot with a registered provider.
    pub fn swap(
        &mut self,
        slot: &str,
        replacement: &str,
    ) -> Option<Arc<dyn BrowserEngineProvider>> {
        let provider = self.get(replacement)?;
        Some(std::mem::replace(self.0.get_mut(slot)?, provider))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NumeraCore;
    impl BrowserEngineProvider for NumeraCore {
        fn id(&self) -> &'static str {
            "numera-core"
        }
        fn display_name(&self) -> &'static str {
            "Numera Core"
        }
        fn capabilities(&self) -> EngineCapabilities {
            EngineCapabilities {
                custom_core: true,
                ..EngineCapabilities::default()
            }
        }
        fn check_update(&self) -> Result<CoreUpdateStatus, EngineError> {
            Ok(CoreUpdateStatus::Available {
                version: "2".into(),
            })
        }
        fn apply_update(&self, clean_old: bool) -> Result<CoreUpdateReceipt, EngineError> {
            Ok(CoreUpdateReceipt {
                version: "2".into(),
                cleaned_old: clean_old,
            })
        }
    }

    #[test]
    fn custom_core_can_replace_every_builtin_slot() -> io::Result<()> {
        let mut registry = ProviderRegistry::default();
        assert!(registry.get("numera-core").is_none());
        assert!(registry.register(Arc::new(NumeraCore)).is_none());
        for (id, _, _) in BUILTINS {
            assert_eq!(
                registry.swap(id, "numera-core").map(|old| old.id()),
                Some(id)
            );
            let provider = registry
                .get(id)
                .ok_or_else(|| io::Error::other("missing provider"))?;
            assert_eq!(provider.id(), "numera-core");
            assert!(provider.capabilities().custom_core);
            assert!(provider.apply_update(true)?.cleaned_old);
        }
        assert!(registry.swap("absent", "numera-core").is_none());
        assert!(registry.swap("cloak", "absent").is_none());
        Ok(())
    }
}
