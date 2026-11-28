use serde::Serialize;
use std::path::PathBuf;

pub const NCB2_CONTRACT_MAJOR: u32 = 2;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CoreV2Status {
    Installed {
        version: String,
        contract_major: u32,
        binary_path: PathBuf,
    },
    Missing {
        reason: String,
    },
    Incompatible {
        found_major: u32,
        expected_major: u32,
        reason: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CoreV2Error {
    Incompatible { found: u32, expected: u32 },
    Missing,
    MissingVersion,
}
impl std::fmt::Display for CoreV2Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Incompatible { found, expected } => write!(
                f,
                "Numera Core contract major {found} is incompatible; expected {expected}"
            ),
            Self::Missing => f.write_str("Numera Core package binary is missing"),
            Self::MissingVersion => f.write_str("Numera Core package version is missing"),
        }
    }
}
impl std::error::Error for CoreV2Error {}

pub fn validate_contract_major(found: u32) -> Result<(), CoreV2Error> {
    if found == NCB2_CONTRACT_MAJOR {
        Ok(())
    } else {
        Err(CoreV2Error::Incompatible {
            found,
            expected: NCB2_CONTRACT_MAJOR,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CoreV2PackageState {
    pub version: String,
    pub contract_major: u32,
    pub binary_path: PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CoreV2Capabilities {
    pub cancellation: bool,
    pub recovery: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CoreV2LaunchPlan {
    pub(super) package: CoreV2PackageState,
    pub(super) profile_id: String,
}

impl CoreV2LaunchPlan {
    pub fn package(&self) -> &CoreV2PackageState {
        &self.package
    }

    pub fn profile_id(&self) -> &str {
        &self.profile_id
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CoreV2Cancellation {
    pub session_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CoreV2Recovery {
    pub session_id: String,
    pub package: CoreV2PackageState,
}
