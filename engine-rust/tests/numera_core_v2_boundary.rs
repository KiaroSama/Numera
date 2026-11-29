use numera_core::browser::providers::numera_core_v2::{
    CoreV2Error, CoreV2PackageState, CoreV2Status, describe_status, package_status, plan_launch,
    validate_contract_major,
};
use std::path::PathBuf;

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
