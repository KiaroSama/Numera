use numera_core::{
    browser::{effective_identity::*, sdk::fingerprint::Model},
    conversion,
    storage::repo::ProfileRepo,
};
use serde_json::{Map, Number, json};
use std::collections::BTreeMap;

#[test]
fn effective_identity_survives_preparation_and_profile_backup()
-> Result<(), Box<dyn std::error::Error>> {
    let root = super::fresh();
    let restored = super::fresh();
    let archive = super::fresh();
    let destination = archive.path().join("identity.zip");
    let profile = conversion::to_engine(
        &json!({"id":"identity", "name":"Identity", "engine":"camoufox", "seed":42}),
        1000.0,
    )
    .map_err(std::io::Error::other)?;
    let path = root.path().join("user-data/identity");
    let repo = ProfileRepo::new(root.path().to_owned(), None);
    repo.save(profile, 1000.0)?;
    let model = Model::embedded()?;
    let conditions = BTreeMap::from([
        ("browser".into(), "firefox".into()),
        ("os".into(), "Windows".into()),
    ]);
    let prepared = |dir: &std::path::Path| -> std::io::Result<EffectiveIdentityRecord> {
        let input = identity_preparation(dir, "identity", &Number::from(42))?;
        if let Some(record) = input.replay() {
            return Ok(record.clone());
        }
        let model_fields = model.generate_seeded(&conditions, input.generator_seed())?;
        input.persist(Map::from_iter([("config".into(), model_fields)]))
    };
    let initial = prepared(&path)?;
    assert_eq!(initial, prepared(&path)?);
    let backup = repo
        .backup("identity", &destination, "fixture-host")?
        .expect("backup created");
    ProfileRepo::new(restored.path().to_owned(), None).restore(
        &backup,
        false,
        "fixture-host",
        1000.0,
    )?;
    assert_eq!(
        initial,
        prepared(&restored.path().join("user-data/identity"))?
    );
    let copy = ProfileRepo::new(restored.path().to_owned(), None).restore(
        &backup,
        true,
        "fixture-host",
        1000.0,
    )?;
    let copied =
        load_effective_identity(&restored.path().join("user-data").join(&copy.id), &copy.id)?
            .expect("copied identity");
    assert_eq!(copied.profile_id, copy.id);
    assert_eq!(copied.resolved_fields, initial.resolved_fields);
    regenerate_effective_identity(&path, "identity")?;
    assert_eq!(
        load_effective_identity(&path, "identity")?,
        Some(initial.clone())
    );
    let next = prepared(&path)?;
    assert_ne!(initial.salt, next.salt);
    assert_eq!(initial.created_at, next.created_at);
    assert_eq!(next, prepared(&path)?);
    let other = identity_preparation(
        &root.path().join("user-data/other"),
        "other",
        &Number::from(42),
    )?;
    assert_ne!(
        other.generator_seed(),
        identity_preparation(&path, "identity", &Number::from(42))?.generator_seed()
    );
    Ok(())
}
