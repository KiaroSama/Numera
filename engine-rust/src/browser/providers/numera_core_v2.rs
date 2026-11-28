//! Contract boundary for the separately delivered Numera Core runtime.
mod contract;
mod transport;

pub use contract::*;
use serde::Serialize;
use std::path::PathBuf;
pub use transport::CoreV2Transport;

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CoreV2Descriptor {
    pub contract_major: u32,
    pub status: &'static str,
    pub reason: Option<String>,
    pub installed_version: Option<String>,
    pub binary_path: Option<PathBuf>,
}

impl From<CoreV2Status> for CoreV2Descriptor {
    fn from(status: CoreV2Status) -> Self {
        let (status, reason, installed_version, binary_path) = match status {
            CoreV2Status::Installed {
                version,
                binary_path,
                ..
            } => ("installed", None, Some(version), Some(binary_path)),
            CoreV2Status::Missing { reason } => ("missing", Some(reason), None, None),
            CoreV2Status::Incompatible { reason, .. } => ("incompatible", Some(reason), None, None),
        };
        Self {
            contract_major: NCB2_CONTRACT_MAJOR,
            status,
            reason,
            installed_version,
            binary_path,
        }
    }
}

pub fn describe_status() -> CoreV2Descriptor {
    package_status(None).into()
}

pub fn package_status(package: Option<&CoreV2PackageState>) -> CoreV2Status {
    let Some(package) = package else {
        return CoreV2Status::Missing {
            reason: "No Numera Core package is configured".into(),
        };
    };
    match validate_package(package) {
        Ok(()) => CoreV2Status::Installed {
            version: package.version.clone(),
            contract_major: package.contract_major,
            binary_path: package.binary_path.clone(),
        },
        Err(error @ CoreV2Error::Incompatible { found, expected }) => CoreV2Status::Incompatible {
            found_major: found,
            expected_major: expected,
            reason: error.to_string(),
        },
        Err(error) => CoreV2Status::Missing {
            reason: error.to_string(),
        },
    }
}

pub fn plan_launch(
    package: CoreV2PackageState,
    profile_id: String,
) -> Result<CoreV2LaunchPlan, CoreV2Error> {
    validate_package(&package)?;
    Ok(CoreV2LaunchPlan {
        package,
        profile_id,
    })
}

fn validate_package(package: &CoreV2PackageState) -> Result<(), CoreV2Error> {
    validate_contract_major(package.contract_major)?;
    if !package.binary_path.is_absolute() || !package.binary_path.is_file() {
        return Err(CoreV2Error::Missing);
    }
    if package.version.trim().is_empty() {
        return Err(CoreV2Error::MissingVersion);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiates_exact_major_and_rejects_incompatible_launch_before_dispatch() {
        assert_eq!(validate_contract_major(2), Ok(()));
        for found in [0, 1, 3, u32::MAX] {
            let package = CoreV2PackageState {
                version: "fixture".into(),
                contract_major: found,
                binary_path: PathBuf::new(),
            };
            assert_eq!(
                plan_launch(package, "fixture-profile".into()),
                Err(CoreV2Error::Incompatible { found, expected: 2 })
            );
        }
    }

    #[test]
    fn missing_package_is_reported_without_a_path_or_version() -> Result<(), serde_json::Error> {
        let status = describe_status();
        let report = serde_json::to_value(status)?;
        assert_eq!(report["status"], "missing");
        assert_eq!(report["contract_major"], 2);
        assert!(report["reason"].is_string());
        assert!(report["installed_version"].is_null());
        assert!(report["binary_path"].is_null());
        let missing = CoreV2PackageState {
            version: "fixture".into(),
            contract_major: 2,
            binary_path: PathBuf::new(),
        };
        assert!(matches!(
            package_status(Some(&missing)),
            CoreV2Status::Missing { .. }
        ));
        assert_eq!(
            plan_launch(missing, "fixture-profile".into()),
            Err(CoreV2Error::Missing)
        );
        Ok(())
    }
}
