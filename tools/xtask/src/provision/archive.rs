use crate::ci::{self, Result};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

pub(super) fn member(name: &str) -> Result<PathBuf> {
    let path = Path::new(name.trim_end_matches('/'));
    if name.is_empty()
        || name.contains(['\\', ':'])
        || name.chars().any(char::is_control)
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
        || name
            .trim_end_matches('/')
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | ".."))
    {
        return ci::fail("Vendor archive contains an unsafe path");
    }
    Ok(path.to_owned())
}

/// Unpack regular bytes and materialize only contained vendor symlinks. The
/// resulting resource tree contains no links and can be inventoried portably.
pub fn extract(archive: &Path, destination: &Path, prefix: &str) -> Result<()> {
    if archive
        .extension()
        .is_some_and(|extension| extension == "tgz")
    {
        return extract_package(archive, destination, prefix);
    }
    fs::create_dir_all(
        destination
            .parent()
            .ok_or("Vendor destination parent missing")?,
    )?;
    fs::create_dir(destination)?;
    let mut archive = zip::ZipArchive::new(fs::File::open(archive)?)?;
    if archive.len() > 100_000 {
        return ci::fail("Vendor archive has too many entries");
    }
    let mut total = 0u64;
    let mut names = BTreeSet::new();
    let mut links = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let entry_name = entry.name()?;
        let Some(name) = entry_name.strip_prefix(prefix) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let relative = member(name)?;
        let target = destination.join(&relative);
        if !names.insert(relative.clone()) {
            return ci::fail("Duplicate vendor archive member");
        }
        total = total
            .checked_add(entry.size())
            .ok_or("Vendor archive exceeds its bound")?;
        if total > 8 * 1024 * 1024 * 1024 || entry.size() > 2 * 1024 * 1024 * 1024 {
            return ci::fail("Expanded vendor archive exceeds its bound");
        }
        if entry.is_dir() {
            fs::create_dir_all(target)?;
            continue;
        }
        let mode = entry.unix_mode().unwrap_or(0o100644);
        if mode & 0o170000 == 0o120000 {
            let mut value = String::new();
            entry.take(4097).read_to_string(&mut value)?;
            if value.len() > 4096
                || value.contains(['\\', ':'])
                || value.chars().any(char::is_control)
            {
                return ci::fail("Vendor link target is invalid");
            }
            let mut resolved = relative
                .parent()
                .ok_or("Vendor link parent missing")?
                .to_owned();
            for component in Path::new(&value).components() {
                match component {
                    Component::Normal(value) => resolved.push(value),
                    Component::CurDir => {}
                    Component::ParentDir if resolved.pop() => {}
                    _ => return ci::fail("Vendor archive link escapes its root"),
                }
            }
            links.push((relative, resolved));
            continue;
        }
        if mode & 0o170000 != 0 && mode & 0o170000 != 0o100000 {
            return ci::fail("Vendor archive contains a special file");
        }
        fs::create_dir_all(target.parent().ok_or("Vendor member parent missing")?)?;
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)?;
        let copied = crate::progress::copy(&mut entry, &mut output)?;
        if copied != entry.size() {
            return ci::fail("Vendor archive member is truncated");
        }
        output.flush()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target, fs::Permissions::from_mode(mode & 0o777))?;
        }
    }
    let mut copied_bytes = total;
    let mut copied_entries = names.len();
    for _ in 0..16 {
        if links.is_empty() {
            return Ok(());
        }
        let mut pending = Vec::new();
        let waiting: BTreeSet<_> = links.iter().map(|(path, _)| path.clone()).collect();
        for (relative, resolved) in links {
            if relative.starts_with(&resolved) {
                return ci::fail("Vendor archive link points to itself or an ancestor");
            }
            let source = destination.join(&resolved);
            let depends_on_link = source.is_dir()
                && waiting
                    .range(resolved.clone()..)
                    .next()
                    .is_some_and(|path| path.starts_with(&resolved));
            if source.exists() && !depends_on_link {
                copy_tree(
                    &source,
                    &destination.join(relative),
                    0,
                    &mut copied_bytes,
                    &mut copied_entries,
                )?;
            } else {
                pending.push((relative, resolved));
            }
        }
        links = pending;
    }
    ci::fail("Vendor archive has unresolved or cyclic links")
}

/// The official platform-independent transport package contains regular files
/// only. Read each member ourselves so tar links, special files, duplicate
/// names and paths outside the declared package cannot reach the resource tree.
fn extract_package(archive: &Path, destination: &Path, prefix: &str) -> Result<()> {
    fs::create_dir_all(destination.parent().ok_or("Package parent missing")?)?;
    fs::create_dir(destination)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(archive)?));
    let mut names = BTreeSet::new();
    let mut total = 0u64;
    // Raw mode exposes extension headers instead of allowing tar to allocate
    // unbounded GNU/PAX metadata before our size/type checks can run.
    for (index, entry) in archive.entries()?.raw(true).enumerate() {
        let mut entry = entry?;
        if index >= 10_000 {
            return ci::fail("Vendor package has too many entries");
        }
        let raw = entry.path_bytes();
        let name = std::str::from_utf8(&raw)?;
        let name = name
            .strip_prefix(prefix)
            .ok_or("Vendor package member has an unexpected prefix")?;
        let size = entry.size();
        total = total
            .checked_add(size)
            .ok_or("Vendor package size overflow")?;
        if size > 16 * 1024 * 1024 || total > 128 * 1024 * 1024 {
            return ci::fail("Expanded vendor package exceeds its bound");
        }
        if name.is_empty() && entry.header().entry_type().is_dir() && size == 0 {
            continue;
        }
        let relative = member(name)?;
        if !names.insert(relative.clone()) {
            return ci::fail("Duplicate vendor package member");
        }
        let target = destination.join(relative);
        let kind = entry.header().entry_type();
        if kind.is_dir() && size == 0 {
            fs::create_dir_all(target)?;
        } else if kind.is_file() {
            fs::create_dir_all(target.parent().ok_or("Package member parent missing")?)?;
            let mut output = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)?;
            if crate::progress::copy(&mut entry, &mut output)? != size {
                return ci::fail("Vendor package member is truncated");
            }
            output.flush()?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(
                    &target,
                    fs::Permissions::from_mode(entry.header().mode()? & 0o777),
                )?;
            }
        } else {
            return ci::fail("Vendor package contains a link or special file");
        }
    }
    if names.is_empty() {
        return ci::fail("Vendor package is empty");
    }
    Ok(())
}

fn copy_tree(
    source: &Path,
    target: &Path,
    depth: usize,
    bytes: &mut u64,
    entries: &mut usize,
) -> Result<()> {
    if depth > 128 || fs::symlink_metadata(source)?.file_type().is_symlink() {
        return ci::fail("Vendor resource has an unresolved link or excessive depth");
    }
    *entries += 1;
    if *entries > 100_000 {
        return ci::fail("Materialized vendor archive has too many entries");
    }
    if source.is_file() {
        *bytes = bytes
            .checked_add(fs::metadata(source)?.len())
            .ok_or("Materialized vendor archive exceeds its bound")?;
        if *bytes > 8 * 1024 * 1024 * 1024 {
            return ci::fail("Materialized vendor archive exceeds its bound");
        }
        fs::create_dir_all(target.parent().ok_or("Resource target parent missing")?)?;
        if target.exists() {
            return ci::fail("Vendor link materialization would overwrite a file");
        }
        fs::copy(source, target)?;
    } else if source.is_dir() {
        fs::create_dir_all(target)?;
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            copy_tree(
                &entry.path(),
                &target.join(entry.file_name()),
                depth + 1,
                bytes,
                entries,
            )?;
        }
    } else {
        return ci::fail("Vendor resource is not a regular file or directory");
    }
    Ok(())
}
