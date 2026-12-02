use crate::storage::{atomic, paths::safe_id};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const FILE: &str = ".numera-effective-identity.json";
const SCHEMA: u32 = 1;
const GENERATOR: &str = "camoufox-1";
const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IdentityGeneration {
    pub version: u32,
    pub firefox_major: u32,
    pub application_sha256: String,
    pub properties_sha256: String,
    pub catalog_sha256: String,
    pub model_sha256: String,
    pub font_configuration_sha256: String,
    pub host_os: String,
    pub host_arch: String,
}

impl IdentityGeneration {
    fn valid(&self) -> bool {
        self.version == 1
            && (100..=999).contains(&self.firefox_major)
            && [&self.host_os, &self.host_arch]
                .iter()
                .all(|value| !value.is_empty() && value.len() <= 32)
            && [
                &self.application_sha256,
                &self.properties_sha256,
                &self.catalog_sha256,
                &self.model_sha256,
                &self.font_configuration_sha256,
            ]
            .iter()
            .all(|value| {
                value.len() == 64
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectiveIdentityRecord {
    pub schema_version: u32,
    pub generator_version: String,
    pub profile_id: String,
    pub engine_family: String,
    pub seed: Number,
    pub salt: u64,
    pub resolved_fields: Map<String, Value>,
    pub created_at: u64,
    pub updated_at: u64,
}

impl EffectiveIdentityRecord {
    fn generation(&self) -> Option<IdentityGeneration> {
        serde_json::from_value(self.resolved_fields.get("generation")?.clone())
            .ok()
            .filter(IdentityGeneration::valid)
    }

    pub(crate) fn migration_reason(&self) -> Option<&'static str> {
        if self.generator_version != GENERATOR {
            Some(
                "Stored Camoufox identity generator is unsupported; regenerate its effective identity before launching",
            )
        } else if self.generation().is_none() {
            Some(
                "Stored Camoufox identity has no supported engine/resource generation; regenerate its effective identity before launching",
            )
        } else {
            None
        }
    }
}

impl std::fmt::Debug for EffectiveIdentityRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EffectiveIdentityRecord")
            .field("schema_version", &self.schema_version)
            .field("generator_version", &self.generator_version)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize, Deserialize)]
struct Stored {
    #[serde(flatten)]
    record: EffectiveIdentityRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_salt: Option<u64>,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(feature = "native-browser")]
#[derive(Debug)]
pub(crate) struct IdentityMigrationRequired(&'static str);

#[cfg(feature = "native-browser")]
impl std::fmt::Display for IdentityMigrationRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
#[cfg(feature = "native-browser")]
impl std::error::Error for IdentityMigrationRequired {}

#[cfg(feature = "native-browser")]
pub(crate) fn migration_required(message: &'static str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        IdentityMigrationRequired(message),
    )
}

fn linked(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0 || metadata.is_symlink()
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

fn path(dir: &Path, profile_id: &str) -> io::Result<PathBuf> {
    safe_id(profile_id).map_err(io::Error::other)?;
    for part in dir.parent().into_iter().chain([dir]) {
        match fs::symlink_metadata(part) {
            Ok(meta) if !meta.is_dir() || linked(&meta) => {
                return Err(invalid(
                    "Effective identity requires an owned profile directory",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(dir.join(FILE))
}

fn read(path: &Path, profile_id: &str) -> io::Result<Option<Stored>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() || linked(&meta) => {
            return Err(invalid("Effective identity is not a regular file"));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(invalid("Effective identity exceeds its size limit"));
    }
    let stored: Stored =
        serde_json::from_slice(&bytes).map_err(|_| invalid("Effective identity is invalid"))?;
    if stored.record.profile_id != profile_id || stored.record.engine_family != "firefox" {
        return Err(invalid(
            "Effective identity belongs to a different profile or engine family",
        ));
    }
    if stored.record.schema_version != SCHEMA {
        return Err(invalid(
            "Effective identity schema is unsupported; migrate before launching",
        ));
    }
    Ok(Some(stored))
}

fn write(path: &Path, stored: &Stored) -> io::Result<()> {
    let bytes = serde_json::to_vec(stored).map_err(io::Error::other)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(invalid("Effective identity exceeds its size limit"));
    }
    atomic::write_bytes(path, &bytes)
}

fn fresh_salt() -> io::Result<u64> {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes)
        .map_err(|_| io::Error::other("Effective identity entropy unavailable"))?;
    Ok(u64::from_le_bytes(bytes))
}

pub fn load_effective_identity(
    dir: &Path,
    profile_id: &str,
) -> io::Result<Option<EffectiveIdentityRecord>> {
    Ok(read(&path(dir, profile_id)?, profile_id)?.map(|stored| stored.record))
}

/// Queue regeneration under the profile's exclusive session lease. The last
/// complete record remains readable until the next preparation replaces it.
pub fn regenerate_effective_identity(dir: &Path, profile_id: &str) -> io::Result<()> {
    let path = path(dir, profile_id)?;
    if let Some(mut stored) = read(&path, profile_id)? {
        stored.pending_salt = Some(fresh_salt()?);
        write(&path, &stored)?;
    }
    Ok(())
}

pub(crate) fn rebind_restored_identity(dir: &Path, old_id: &str, new_id: &str) -> io::Result<()> {
    let path = path(dir, new_id)?;
    if let Some(mut stored) = read(&path, old_id)? {
        stored.record.profile_id = new_id.into();
        write(&path, &stored)?;
    }
    Ok(())
}

#[doc(hidden)]
pub struct IdentityPreparation {
    path: PathBuf,
    profile_id: String,
    seed: Number,
    salt: u64,
    previous: Option<Stored>,
}

/// The caller must own the browser session lease throughout preparation.
#[doc(hidden)]
pub fn identity_preparation(
    dir: &Path,
    profile_id: &str,
    seed: &Number,
) -> io::Result<IdentityPreparation> {
    let path = path(dir, profile_id)?;
    let previous = read(&path, profile_id)?;
    let salt = match &previous {
        Some(stored) => stored.pending_salt.unwrap_or(stored.record.salt),
        None => fresh_salt()?,
    };
    let seed = previous
        .as_ref()
        .filter(|stored| stored.pending_salt.is_none())
        .map_or_else(|| seed.clone(), |stored| stored.record.seed.clone());
    Ok(IdentityPreparation {
        path,
        profile_id: profile_id.into(),
        seed,
        salt,
        previous,
    })
}

impl IdentityPreparation {
    pub fn replay(&self) -> Option<&EffectiveIdentityRecord> {
        self.previous
            .as_ref()
            .filter(|stored| stored.pending_salt.is_none())
            .map(|stored| &stored.record)
    }

    #[cfg(feature = "native-browser")]
    pub(crate) fn require_generation(&self, generation: &IdentityGeneration) -> io::Result<()> {
        if let Some(record) = self.replay() {
            if let Some(reason) = record.migration_reason() {
                return Err(migration_required(reason));
            }
            if record.generation().as_ref() != Some(generation) {
                return Err(migration_required(
                    "Camoufox engine, identity resources, or host platform changed; regenerate the effective identity before launching",
                ));
            }
        }
        Ok(())
    }

    pub fn generator_seed(&self) -> u64 {
        let mut hash = Sha256::new();
        hash.update(self.profile_id.as_bytes());
        hash.update([0]);
        hash.update(self.seed.to_string().as_bytes());
        hash.update(self.salt.to_le_bytes());
        let mut seed = [0; 8];
        seed.copy_from_slice(&hash.finalize()[..8]);
        u64::from_le_bytes(seed)
    }

    pub fn persist(
        self,
        resolved_fields: Map<String, Value>,
    ) -> io::Result<EffectiveIdentityRecord> {
        if self.replay().is_some() {
            return Err(invalid(
                "Effective identity must be replayed until regeneration is requested",
            ));
        }
        let parent = self
            .path
            .parent()
            .ok_or_else(|| invalid("Effective identity needs a profile directory"))?;
        fs::create_dir_all(parent)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_secs();
        let record = EffectiveIdentityRecord {
            schema_version: SCHEMA,
            generator_version: GENERATOR.into(),
            profile_id: self.profile_id,
            engine_family: "firefox".into(),
            seed: self.seed,
            salt: self.salt,
            resolved_fields,
            created_at: self
                .previous
                .as_ref()
                .map_or(now, |stored| stored.record.created_at),
            updated_at: self
                .previous
                .as_ref()
                .map_or(now, |stored| now.max(stored.record.updated_at)),
        };
        let stored = Stored {
            record,
            pending_salt: None,
        };
        write(&self.path, &stored)?;
        Ok(stored.record)
    }
}
