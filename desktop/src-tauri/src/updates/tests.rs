use super::*;
use ed25519_dalek::{Signer, SigningKey};
use serde_json::json;
use std::{fs, io, path::PathBuf};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/update-tests")
            .join(files::nonce().expect("Fixture nonce"));
        fs::create_dir_all(&root).expect("Fixture root");
        Self(root)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[path = "theme_tests.rs"]
mod theme_tests;

fn key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}
fn file(path: &str, bytes: &[u8]) -> manifest::InstalledFile {
    manifest::InstalledFile::Regular(manifest::RegularFile {
        path: path.into(),
        size: bytes.len() as u64,
        sha256: manifest::digest(bytes),
        executable: false,
    })
}
fn build(root: &std::path::Path, generation: u64, bytes: &[u8]) -> manifest::Build {
    let shell = if cfg!(windows) {
        if generation == 1 {
            "numera.exe"
        } else {
            "Numera Browser.exe"
        }
    } else if generation == 1 || cfg!(target_os = "macos") {
        "numera"
    } else {
        "Numera Browser"
    };
    fs::create_dir_all(root).expect("Build root");
    fs::write(root.join(shell), bytes).expect("Shell fixture");
    let build = manifest::Build {
        schema: 1,
        owner: "KiaroSama".into(),
        product: manifest::PRODUCT.into(),
        version: "0.36.0".into(),
        source_sha: format!("{generation:040x}"),
        generation,
        platform: manifest::platform().expect("Platform").into(),
        minimum_protocol: 1,
        components: json!({"sdk":{},"browsers":{}}),
        bundled_browsers: None,
        files: vec![file(shell, bytes)],
    };
    let bytes = serde_json::to_vec(&build).expect("Build JSON");
    fs::write(root.join("BUILD.json"), &bytes).expect("Build inventory");
    fs::write(root.join("BUILD.sig"), key().sign(&bytes).to_bytes()).expect("Build signature");
    build
}
#[test]
fn hex_identity_is_derived_from_every_input_byte_and_rejects_noncanonical_text() {
    assert_eq!(
        manifest::decode_hex::<4>("00a1fe7b").unwrap(),
        [0, 161, 254, 123]
    );
    assert_eq!(manifest::decode_hex::<2>("abcd").unwrap(), [171, 205]);
    for invalid in ["", "abc", "abcde", "ABCD", "ab g", "éab"] {
        assert!(
            manifest::decode_hex::<2>(invalid).is_err(),
            "accepted {invalid:?}"
        );
    }
}

#[test]
fn discovery_uses_the_published_raw_signature_asset_name() {
    let source = "a".repeat(40);
    let (metadata, signature) = download::manifest_urls(&source);
    assert_eq!(metadata,format!("https://github.com/KiaroSama/Numera-Browser/releases/download/build-{source}/update-manifest.json"));
    assert_eq!(signature,format!("https://github.com/KiaroSama/Numera-Browser/releases/download/build-{source}/update-manifest.sig"));
}
#[test]
fn signed_manifest_rejects_tamper_wrong_key_replay_and_unsupported_platform() {
    let platform = manifest::platform().expect("Platform");
    let value = json!({"schema":1,"repository":manifest::REPOSITORY,"product":manifest::PRODUCT,"version":"0.36.0","source_sha":"a".repeat(40),"generation":2,"created_at":1000,"expires_at":2000,"minimum_protocol":1,"components":{(platform):{"sdk":{},"browsers":{}}},"assets":[{"platform":platform,"name":"numera-fixture.zip","size":10,"sha256":"b".repeat(64),"expanded_size":20,"max_members":4,"archive_root":manifest::PRODUCT,"build_manifest_sha256":"c".repeat(64)}]});
    let bytes = serde_json::to_vec(&value).expect("Manifest");
    let signature = key().sign(&bytes).to_bytes();
    let public = key().verifying_key().to_bytes();
    assert!(manifest::signed_manifest(&bytes, &signature, &public, platform, 1, 1200).is_ok());
    let mut changed = bytes.clone();
    changed.push(b' ');
    assert!(manifest::signed_manifest(&changed, &signature, &public, platform, 1, 1200).is_err());
    assert!(manifest::signed_manifest(
        &bytes,
        &signature,
        &SigningKey::from_bytes(&[8; 32]).verifying_key().to_bytes(),
        platform,
        1,
        1200
    )
    .is_err());
    assert!(manifest::signed_manifest(&bytes, &signature, &public, platform, 2, 1200).is_err());
    assert!(
        manifest::signed_manifest(&bytes, &signature, &public, "unsupported", 1, 1200).is_err()
    );
    assert!(manifest::signed_manifest(&bytes, &signature, &public, platform, 1, 2001).is_err());
}
#[test]
fn signed_windows_arm64_inventory_accepts_explicit_or_legacy_browser_metadata() -> io::Result<()> {
    let key = key();
    for bundled in [None, Some(false), Some(true)] {
        let mut value = json!({"schema":1,"owner":"KiaroSama","product":manifest::PRODUCT,
            "version":"0.36.0","source_sha":"a".repeat(40),"generation":2,"platform":"windows-arm64",
            "minimum_protocol":1,"components":{},"files":[file("numera.exe", b"shell")]});
        if let Some(bundled) = bundled {
            value["bundled_browsers"] = bundled.into();
        }
        let bytes = serde_json::to_vec(&value).map_err(io::Error::other)?;
        let build = manifest::signed_build(
            &bytes,
            &key.sign(&bytes).to_bytes(),
            &key.verifying_key().to_bytes(),
            "windows-arm64",
        )?;
        assert_eq!(build.bundled_browsers, bundled);
    }
    Ok(())
}

#[test]
fn signed_windows_inventory_selects_its_own_shell_for_upgrade_or_rollback() -> io::Result<()> {
    let key = key();
    for (platform, names, engine) in [
        (
            "windows-x64",
            ["numera.exe", "Numera Browser.exe"],
            "engine/numera-engine.exe",
        ),
        (
            "windows-arm64",
            ["numera.exe", "Numera Browser.exe"],
            "engine/numera-engine.exe",
        ),
        (
            "linux-x64",
            ["numera", "Numera Browser"],
            "engine/numera-engine",
        ),
        (
            "linux-arm64",
            ["numera", "Numera Browser"],
            "engine/numera-engine",
        ),
    ] {
        for name in names {
            let mut value = json!({"schema":1,"owner":"KiaroSama","product":manifest::PRODUCT,
                "version":"0.40.0","source_sha":"a".repeat(40),"generation":2,"platform":platform,
                "minimum_protocol":1,"components":{},"files":[file(name, b"shell")]});
            let signed = |value: &serde_json::Value| {
                let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
                manifest::signed_build(
                    &bytes,
                    &key.sign(&bytes).to_bytes(),
                    &key.verifying_key().to_bytes(),
                    platform,
                )
            };
            assert_eq!(signed(&value)?.shell_name()?, name);
            value["files"] = json!([file(engine, b"engine")]);
            assert!(signed(&value).is_err());
        }
    }
    Ok(())
}

#[test]
fn signed_build_must_match_the_exact_approved_offer_identity_and_inventory() {
    let public = key().verifying_key().to_bytes();
    let original = json!({
        "schema": 1, "owner": "KiaroSama", "product": manifest::PRODUCT,
        "version": "0.36.0", "source_sha": "a".repeat(40), "generation": 2,
        "platform": "linux-x64", "minimum_protocol": 1,
        "components": {"sdk": {}, "browsers": {}},
        "files": [{"path": "numera", "size": 3, "sha256": manifest::digest(b"old"),
                   "executable": true}]
    });
    let check = |candidate: &serde_json::Value, approved_digest: Option<&str>| {
        let bytes = serde_json::to_vec(candidate).expect("Build inventory");
        let digest = manifest::digest(&bytes);
        let build = manifest::signed_build(
            &bytes,
            &key().sign(&bytes).to_bytes(),
            &public,
            candidate["platform"].as_str().expect("Build platform"),
        )
        .expect("Candidate has a valid trusted build signature and inventory");
        let offer = json!({
            "schema": 1, "repository": manifest::REPOSITORY, "product": manifest::PRODUCT,
            "version": "0.36.0", "source_sha": "a".repeat(40), "generation": 2,
            "created_at": 1000, "expires_at": 2000, "minimum_protocol": 1,
            "components": {"linux-x64": {"sdk": {}, "browsers": {}}},
            "assets": [{"platform": "linux-x64", "name": "numera-fixture.tar.gz",
                        "size": 10, "sha256": "b".repeat(64), "expanded_size": 20,
                        "max_members": 4, "archive_root": manifest::PRODUCT,
                        "build_manifest_sha256": approved_digest.unwrap_or(&digest)}]
        });
        let metadata = serde_json::to_vec(&offer).expect("Approved offer");
        let offer = manifest::signed_manifest(
            &metadata,
            &key().sign(&metadata).to_bytes(),
            &public,
            "linux-x64",
            1,
            1200,
        )
        .expect("Offer has a valid trusted signature and compatible generation");
        offer.validate_build(&build, &digest)
    };
    assert!(check(&original, None).is_ok());
    for (field, replacement) in [
        ("version", json!("0.36.1")),
        ("source_sha", json!("d".repeat(40))),
        ("generation", json!(3)),
        (
            "components",
            json!({"sdk": {"playwright": "changed"}, "browsers": {}}),
        ),
        (
            "components",
            json!({"sdk": {}, "browsers": {"playwright": {"revision": "changed"}}}),
        ),
    ] {
        let mut changed = original.clone();
        changed[field] = replacement;
        // The offer authenticates this changed inventory too: only its identity differs.
        assert!(
            check(&changed, None).is_err(),
            "accepted mismatched {field}"
        );
    }
    let mut wrong_platform = original.clone();
    wrong_platform["platform"] = json!("windows-x64");
    wrong_platform["files"][0]["path"] = json!("Numera Browser.exe");
    assert!(check(&wrong_platform, None).is_err());
    let approved = manifest::digest(&serde_json::to_vec(&original).expect("Original inventory"));
    let mut changed_inventory = original.clone();
    changed_inventory["files"][0]["sha256"] = json!(manifest::digest(b"new"));
    assert!(check(&changed_inventory, Some(&approved)).is_err());
    assert!(check(&changed_inventory, None).is_ok());
}
#[test]
fn journaled_activation_and_rollback_preserve_real_format_mutable_data(
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Scratch::new();
    let root = fixture.0.join("portable with spaces");
    let old = build(&root, 1, b"old immutable shell");
    fs::create_dir_all(root.join("data/profiles"))?;
    let profile=br#"{"id":"fixture","name":"Preserved","proxy":{"password":"synthetic-fixture"},"unknown":{"retained":true}}"#;
    fs::write(root.join("data/profiles/fixture.json"), profile)?;
    let journal = transaction::create(&root, &"a".repeat(64))?;
    let next = build(&journal.staged(), 2, b"new immutable shell");
    let mut journal = journal;
    transaction::activate(&mut journal, &old, &next)?;
    assert_eq!(fs::read(root.join("data/profiles/fixture.json"))?, profile);
    assert!(transaction::validate_files(&root, &next).is_ok());
    if old.shell_name()? != next.shell_name()? {
        assert!(!root.join(old.shell_name()?).exists());
    }
    transaction::rollback(&mut journal, &old, &next)?;
    assert!(transaction::validate_files(&root, &old).is_ok());
    if old.shell_name()? != next.shell_name()? {
        assert!(!root.join(next.shell_name()?).exists());
    }
    assert_eq!(fs::read(root.join("data/profiles/fixture.json"))?, profile);
    Ok(())
}
#[test]
fn rollback_preserves_an_occupied_recovery_destination() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Scratch::new();
    let root = fixture.0.join("occupied recovery 日本語");
    let old = build(&root, 2, b"old immutable shell");
    fs::create_dir(root.join("data"))?;
    fs::write(root.join("data/preserved.bin"), b"user data\x00\xff")?;
    let mut journal = transaction::create(&root, &"a".repeat(64))?;
    let next = build(&journal.staged(), 3, b"new immutable shell");
    transaction::activate(&mut journal, &old, &next)?;
    let failed = journal.directory.join("failed");
    fs::create_dir(&failed)?;
    let shell = next.shell_name()?;
    let obstruction = failed.join(shell);
    fs::write(&obstruction, b"unknown recovery evidence")?;
    let journal_path = journal.directory.join("journal.json");
    let before = fs::read(&journal_path)?;

    let error = transaction::rollback(&mut journal, &old, &next)
        .expect_err("Rollback overwrote an occupied recovery destination");
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&obstruction)?, b"unknown recovery evidence");
    assert_eq!(fs::read(root.join(shell))?, b"new immutable shell");
    assert_eq!(
        fs::read(journal.backup().join(old.shell_name()?))?,
        b"old immutable shell"
    );
    assert_eq!(
        fs::read(root.join("data/preserved.bin"))?,
        b"user data\x00\xff"
    );
    assert_eq!(fs::read(&journal_path)?, before);
    assert_eq!(journal.phase, "awaiting-ready");
    transaction::validate_files(&root, &next)?;
    transaction::validate_files(&journal.backup(), &old)?;

    fs::remove_file(&obstruction)?;
    transaction::rollback(&mut journal, &old, &next)?;
    transaction::validate_files(&root, &old)?;
    assert_eq!(fs::read(&obstruction)?, b"new immutable shell");
    assert_eq!(
        fs::read(root.join("data/preserved.bin"))?,
        b"user data\x00\xff"
    );
    assert_eq!(journal.phase, "rollback-pending");
    Ok(())
}
#[test]
fn unsigned_install_and_cancelled_unapproved_download_do_not_mutate_installation(
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Scratch::new();
    let service = Service::new(
        fixture.0.clone(),
        1,
        "synthetic-private-token".into(),
        Arc::new(|| {}),
    )?;
    assert!(!service.status().current.portable);
    assert!(service.download("unapproved", false).is_err());
    assert!(service.install("unapproved", false).is_err());
    assert!(!fixture.0.join("BUILD.json").exists());
    assert!(
        !fs::read_dir(&fixture.0)?.any(|entry| entry.is_ok_and(|entry| entry
            .file_name()
            .to_string_lossy()
            .starts_with(".numera-update-")))
    );
    Ok(())
}
#[test]
fn accepted_cancellation_cannot_become_an_installable_ready_state(
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Scratch::new();
    let service = Service::new(fixture.0.clone(), 1, "fixture".into(), Arc::new(|| {}))?;
    service.set("downloading", "Fixture download");
    service.cancel("")?;
    assert!(service.finish_download().is_err());
    assert_ne!(service.status().state, "ready");
    Ok(())
}

fn signed_offer(
    generation: u64,
    components: Value,
) -> Result<download::Offer, Box<dyn std::error::Error>> {
    let platform = manifest::platform()?;
    let value = json!({"schema":1,"repository":manifest::REPOSITORY,"product":manifest::PRODUCT,
            "version":"0.37.0","source_sha":format!("{generation:040x}"),"generation":generation,
            "created_at":1000,"expires_at":2000,"minimum_protocol":1,
            "components":{(platform):components},
            "assets":[{"platform":platform,"name":"numera-fixture.zip","size":10,
                "sha256":"b".repeat(64),"expanded_size":20,"max_members":4,
                "archive_root":manifest::PRODUCT,"build_manifest_sha256":"c".repeat(64)}]});
    let bytes = serde_json::to_vec(&value)?;
    let signature = key().sign(&bytes).to_bytes().to_vec();
    let manifest = manifest::signed_manifest(
        &bytes,
        &signature,
        &key().verifying_key().to_bytes(),
        platform,
        1,
        1200,
    )?;
    Ok(download::Offer {
        id: manifest::digest(&bytes),
        asset: manifest.assets[0].clone(),
        manifest,
        bytes,
        signature,
        notes: String::new(),
        #[cfg(not(feature = "update-acceptance"))]
        tag: "v0.37.0".into(),
    })
}

#[test]
fn channel_approval_is_bound_to_the_reviewed_signed_manifest(
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Scratch::new();
    let installed = build(&fixture.0, 1, b"installed fixture shell");
    let mut service = Service::new(fixture.0.clone(), 1, "fixture".into(), Arc::new(|| {}))?;
    Arc::get_mut(&mut service)
        .ok_or("Fixture service is shared")?
        .key = key().verifying_key().to_bytes();
    service.state.lock().unwrap().status.current.portable = true;
    service.state.lock().unwrap().offer = Some(signed_offer(2, installed.components)?);
    let review = service.channel_view(channels::Channel::All)?;
    assert_eq!(review["requiresCombined"], false);
    assert_eq!(
        service.channel_view(channels::Channel::App)?["requiresCombined"],
        false
    );
    let approved = review["offerId"].as_str().ok_or("Missing offer identity")?;
    assert_eq!(
        approved,
        service.state.lock().unwrap().offer.as_ref().unwrap().id
    );

    service.state.lock().unwrap().offer = Some(signed_offer(
        3,
        json!({"sdk":{},"browsers":{"playwright":{"version":"159"}}}),
    )?);
    let current = service.channel_view(channels::Channel::All)?;
    assert_eq!(current["requiresCombined"], true);
    assert_eq!(
        service.channel_view(channels::Channel::App)?["requiresCombined"],
        true
    );
    assert_ne!(review["offerId"], current["offerId"]);
    for channel in [channels::Channel::All, channels::Channel::App] {
        let error = service.queue_apply(channel, true, approved).unwrap_err();
        assert!(error.to_string().contains("reviewed update offer changed"));
        assert!(service.operation.lock().unwrap().is_none());
    }
    assert!(service
        .queue_apply(channels::Channel::All, true, "")
        .is_err());
    assert!(
        !fs::read_dir(&fixture.0)?.any(|entry| entry.is_ok_and(|entry| entry
            .file_name()
            .to_string_lossy()
            .starts_with(".numera-update-")))
    );
    Ok(())
}

#[test]
fn accepted_check_clears_the_previous_offer_before_a_gated_worker_can_run(
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Scratch::new();
    let service = Service::new(fixture.0.clone(), 1, "fixture".into(), Arc::new(|| {}))?;
    let offer = signed_offer(2, json!({"sdk":{},"browsers":{}}))?;
    {
        let mut state = service.state.lock().unwrap();
        state.status.state = "available".into();
        state.status.offer = Some(OfferView {
            id: offer.id.clone(),
            version: offer.manifest.version.clone(),
            source_sha: offer.manifest.source_sha.clone(),
            generation: offer.manifest.generation,
            download_bytes: offer.asset.size,
            expanded_bytes: offer.asset.expanded_size,
            components: offer.manifest.components[&service.platform].clone(),
            restart_required: true,
        });
        state.offer = Some(offer);
    }
    let (release, blocked) = std::sync::mpsc::channel();
    service.start_check(move |_| {
        blocked
            .recv_timeout(Duration::from_secs(5))
            .map_err(io::Error::other)?;
        Err(io::Error::other("Synthetic discovery failure"))
    })?;

    let checking = service.channel_view(channels::Channel::All)?;
    assert_eq!(checking["state"], "checking");
    assert!(checking["offerId"].is_null());
    assert!(checking["app"]["update_available"].is_null());
    assert!(service.status().offer.is_none());
    assert!(service.status().can_cancel);
    let error = service.start_check(|_| Ok(())).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    assert_eq!(service.channel_view(channels::Channel::All)?, checking);

    release.send(())?;
    service.shutdown();
    assert_eq!(service.status().state, "failed_check");
    let report = service.channel_view(channels::Channel::All)?;
    assert_eq!(report["state"], "failed_check");
    assert!(report["app"]["update_available"].is_null());
    assert!(!service.status().can_cancel);
    assert!(service.state.lock().unwrap().offer.is_none());

    service.state.lock().unwrap().offer = Some(signed_offer(3, json!({"sdk":{},"browsers":{}}))?);
    service.set("downloading", "Synthetic active download");
    let (release, blocked) = std::sync::mpsc::channel();
    service.start(move |_| {
        blocked
            .recv_timeout(Duration::from_secs(5))
            .map_err(io::Error::other)
    })?;
    let active = service.channel_view(channels::Channel::All)?;
    assert_eq!(
        service.start_check(|_| Ok(())).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(service.channel_view(channels::Channel::All)?, active);
    release.send(())?;
    service.shutdown();
    Ok(())
}
#[test]
fn free_space_query_preserves_path_errors_without_writing_to_the_installation(
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Scratch::new();
    let root = fixture.0.join("portable with spaces é");
    fs::create_dir(&root)?;
    assert!(files::available(&root)? > 0);
    let error = files::available(&root.join("missing")).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert!(error.raw_os_error().is_some());
    assert_eq!(fs::read_dir(&root)?.count(), 0);
    Ok(())
}
#[test]
fn recovery_discovery_retains_each_unfinished_phase_and_refuses_multiple_journals(
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Scratch::new();
    let root = fixture.0.canonicalize()?;
    let mut first = transaction::create(&root, &"a".repeat(64))?;
    let mut second = transaction::create(&root, &"a".repeat(64))?;
    let first_path = first.directory.join("journal.json");
    let second_path = second.directory.join("journal.json");
    first.ticket = "b".repeat(64);
    first.data_root = first.root.join("data");
    for phase in ["staging", "rolled-back", "cancelled", "complete"] {
        first.phase = phase.into();
        first.save()?;
        assert_eq!(recovery::pending(&root)?, None, "phase={phase}");
    }
    for phase in [
        "quiescing",
        "ready",
        "activating",
        "awaiting-ready",
        "rollback-pending",
        "committed-needs-resume",
    ] {
        first.phase = phase.into();
        first.save()?;
        let before = fs::read(&first_path)?;
        assert_eq!(
            recovery::pending(&root)?,
            Some(first_path.clone()),
            "phase={phase}"
        );
        assert_eq!(fs::read(&first_path)?, before);
    }
    second.phase = "ready".into();
    second.ticket = "c".repeat(64);
    second.data_root = second.root.join("data");
    second.save()?;
    let before = [fs::read(&first_path)?, fs::read(&second_path)?];
    let error = recovery::pending(&root).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(
        error.to_string(),
        "Multiple unfinished updates require explicit recovery"
    );
    assert_eq!([fs::read(&first_path)?, fs::read(&second_path)?], before);
    Ok(())
}
#[test]
fn cleanup_removes_only_owned_cache_and_preserves_data() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Scratch::new();
    let root = &fixture.0;
    let data = root.join("data");
    for name in ["profiles", "vault", "settings", "extensions"] {
        fs::create_dir_all(data.join(name))?;
        fs::write(data.join(name).join("keep"), name)?;
    }
    let mut journal = transaction::create(root, &"a".repeat(64))?;
    journal.data_root = data.clone();
    journal.phase = "complete".into();
    journal.save()?;
    fs::create_dir(journal.backup())?;
    fs::write(journal.backup().join("numera"), b"old")?;
    fs::write(journal.directory.join("archive.part"), b"cache")?;
    assert_eq!(super::cleanup::prune(root, &data)?, 8);
    assert_eq!(super::cleanup::prune(root, &data)?, 0);
    assert!(journal.directory.join("journal.json").is_file());
    for name in ["profiles", "vault", "settings", "extensions"] {
        assert_eq!(fs::read(data.join(name).join("keep"))?, name.as_bytes());
    }
    Ok(())
}

#[test]
fn cleanup_refuses_a_cache_containing_the_selected_data_root(
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Scratch::new();
    let mut journal = transaction::create(&fixture.0, &"a".repeat(64))?;
    let data = journal.backup().join("custom");
    fs::create_dir_all(&data)?;
    fs::write(data.join("vault"), b"keep")?;
    journal.phase = "complete".into();
    journal.save()?;
    assert!(super::cleanup::prune(&fixture.0, &data).is_err());
    assert_eq!(fs::read(data.join("vault"))?, b"keep");
    Ok(())
}

#[test]
fn accepted_generation_state_is_not_an_interrupted_transaction(
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Scratch::new();
    transaction::commit_floor(&fixture.0, 5)?;
    assert!(recovery::pending(&fixture.0)?.is_none());
    assert_eq!(transaction::generation_floor(&fixture.0, 1)?, 5);
    transaction::commit_floor(&fixture.0, 2)?;
    assert_eq!(transaction::generation_floor(&fixture.0, 1)?, 5);
    Ok(())
}
#[test]
fn committed_generation_survives_a_lost_final_journal_save(
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Scratch::new();
    let mut journal = transaction::create(&fixture.0, &"a".repeat(64))?;
    journal.phase = "awaiting-ready".into();
    journal.ticket = "b".repeat(64);
    journal.data_root = fixture.0.join("data");
    journal.save()?;
    files::json(
        &journal.directory.join("commit.json"),
        &json!({
            "nonce": journal.nonce, "sourceSha": "c".repeat(40), "generation": 2
        }),
    )?;
    assert_eq!(worker::committed(&journal)?, Some(("c".repeat(40), 2)));
    assert!(recovery::pending(&fixture.0)?.is_some());
    let loaded = transaction::Journal::load(&journal.directory.join("journal.json"))?;
    assert_eq!(worker::committed(&loaded)?, Some(("c".repeat(40), 2)));
    files::json(
        &journal.directory.join("commit.json"),
        &json!({
            "nonce": "d".repeat(64), "sourceSha": "c".repeat(40), "generation": 2
        }),
    )?;
    assert!(worker::committed(&loaded).is_err());
    Ok(())
}
#[test]
fn rollback_remains_pending_until_private_resume_is_confirmed(
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Scratch::new();
    let root = fixture.0.join("rollback");
    let old = build(&root, 1, b"old");
    let mut journal = transaction::create(&root, &"a".repeat(64))?;
    journal.ticket = "b".repeat(64);
    journal.data_root = root.join("data");
    let next = build(&journal.staged(), 2, b"next");
    transaction::activate(&mut journal, &old, &next)?;
    transaction::rollback(&mut journal, &old, &next)?;
    assert_eq!(journal.phase, "rollback-pending");
    assert!(recovery::pending(&root)?.is_some());
    transaction::rollback(&mut journal, &old, &next)?;
    transaction::validate_files(&root, &old)?;
    Ok(())
}
#[test]
fn unsupported_file_directory_transition_refuses_before_mutation(
) -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Scratch::new();
    let root = fixture.0.join("file-directory-change");
    let mut old = build(&root, 1, b"old");
    fs::write(root.join("resource"), b"old resource")?;
    old.files.push(file("resource", b"old resource"));
    let mut journal = transaction::create(&root, &"a".repeat(64))?;
    let mut next = build(&journal.staged(), 2, b"next");
    fs::create_dir(journal.staged().join("resource"))?;
    fs::write(journal.staged().join("resource/data"), b"next resource")?;
    next.files.push(file("resource/data", b"next resource"));
    assert!(transaction::activate(&mut journal, &old, &next).is_err());
    transaction::validate_files(&root, &old)?;
    assert!(!journal.backup().exists());
    Ok(())
}
#[test]
fn file_inventory_refuses_mutable_paths_and_escaping_links() {
    for path in [
        "data/profiles/a.json",
        "../numera",
        "engine/../../data/a",
        "C:/numera.exe",
        "engine/secret\0",
        ".updates/runtime.lock",
        ".numera-update-generation.json",
        ".numera-update-transaction/journal.json",
    ] {
        assert!(manifest::safe_path(path).is_err(), "{path}");
    }
    assert!(manifest::safe_path("engine/sdk/runtime.dll").is_ok());
    assert!(manifest::safe_link("engine/link", "../../outside").is_err());
    assert!(manifest::safe_link("engine/lib/link", "../shared.dll").is_ok());
}
