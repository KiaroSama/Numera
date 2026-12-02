use super::{Os, config, read};
use crate::browser::{effective_identity::IdentityGeneration, sdk::fingerprint};
use sha2::{Digest, Sha256};
use std::{io, path::Path, sync::OnceLock};

fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn catalogs() -> &'static str {
    static DIGEST: OnceLock<String> = OnceLock::new();
    DIGEST.get_or_init(|| {
        let mut hash = Sha256::new();
        for bytes in [
            include_bytes!("camoufox-data/launcher-constants.json").as_slice(),
            include_bytes!("camoufox-data/fonts.json").as_slice(),
            include_bytes!("camoufox-data/font-bases.json").as_slice(),
            include_bytes!("camoufox-data/font-groups.json").as_slice(),
            include_bytes!("camoufox-data/essential-fonts.json").as_slice(),
            include_bytes!("camoufox-data/media-devices.json").as_slice(),
            include_bytes!("camoufox-data/voice-manifests.json").as_slice(),
            include_bytes!("camoufox-data/voice-uris.json").as_slice(),
            include_bytes!("camoufox-data/locale-data.json").as_slice(),
        ] {
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        }
        hex(hash.finalize())
    })
}

fn optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match read(path, 1_048_576) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Bind replay to the selected build metadata and identity-preparation inputs.
/// This is compatibility evidence, not authentication of an external binary or
/// a promise that ambient GPU, system fonts, or every browser surface is fixed.
pub(super) fn current(
    root: &Path,
    os: Os,
    major: u32,
    properties: &[u8],
) -> io::Result<IdentityGeneration> {
    let name = config::os_name(os);
    let font_config = match optional(&root.join("fontconfig").join(name).join("fonts.conf"))? {
        Some(bytes) => Some(bytes),
        None => optional(&root.join("fontconfigs").join(name).join("fonts.conf"))?,
    };
    let groups = optional(&root.join("fonts/groups.json"))?;
    let mut fonts = Sha256::new();
    for bytes in [font_config, groups] {
        match bytes {
            Some(bytes) => {
                fonts.update([1]);
                fonts.update((bytes.len() as u64).to_le_bytes());
                fonts.update(bytes);
            }
            None => fonts.update([0]),
        }
    }
    Ok(IdentityGeneration {
        version: 1,
        firefox_major: major,
        application_sha256: hex(Sha256::digest(read(&root.join("application.ini"), 65_536)?)),
        properties_sha256: hex(Sha256::digest(properties)),
        catalog_sha256: catalogs().into(),
        model_sha256: fingerprint::ARCHIVE_SHA.into(),
        font_configuration_sha256: hex(fonts.finalize()),
        host_os: std::env::consts::OS.into(),
        host_arch: std::env::consts::ARCH.into(),
    })
}
