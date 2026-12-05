//! Explicit vendor provisioning for native distributions. Application/Cargo
//! builds never call this command implicitly, and no Python code is installed.
use crate::ci::{self, Result};
use numera_core::{browser::adapter::restrict_environment, ownership::capture};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

mod archive;
pub use archive::extract;
use archive::member;

const CURL_PARTIAL_FILE: i32 = 18;

pub fn pins() -> Result<Value> {
    Ok(serde_json::from_str(include_str!(
        "../provision-pins.json"
    ))?)
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| io::Error::other("Provision pin is missing").into())
}

fn diagnostic(bytes: &[u8]) -> String {
    const LIMIT: usize = 16 * 1024;
    // Redact before clipping so a cut through a credential cannot publish its
    // suffix without the key/prefix that identifies it to the redactor.
    let text =
        numera_core::ownership::resources::redact_diagnostics(&String::from_utf8_lossy(bytes));
    let mut start = text.len().saturating_sub(LIMIT);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let tail = text[start..]
        .chars()
        .filter(|character| !character.is_control() || ['\n', '\r', '\t'].contains(character))
        .collect::<String>();
    if start > 0 {
        format!("[earlier output omitted]\n{tail}")
    } else {
        tail
    }
}

/// Run an explicitly selected vendor tool with retained ownership and bounded,
/// redacted failure output. No caller may infer success from cleanup alone.
pub fn execute(command: &mut Command, seconds: u64) -> Result<capture::Output> {
    restrict_environment(command);
    command.env_remove("GH_TOKEN").env_remove("GITHUB_TOKEN");
    let mut natural = None;
    let mut initial_reason = "not-observed";
    let mut natural_reason = "not-observed";
    #[cfg(windows)]
    let mut job_details = String::new();
    #[cfg(not(windows))]
    let job_details = "";
    let mut partial = [Vec::new(), Vec::new()];
    let wall = Duration::from_secs(seconds);
    #[cfg(windows)]
    let wall_deadline = std::time::Instant::now()
        .checked_add(wall)
        .ok_or_else(|| io::Error::other("Vendor provisioning deadline overflow"))?;
    let result = capture::run_observed_streamed(
        command,
        capture::Limits {
            wall,
            idle: wall,
            bytes: 2 * 1024 * 1024,
            cleanup: Duration::from_secs(15),
        },
        || false,
        |event, tree| {
            #[cfg(not(windows))]
            let _ = tree;
            if let capture::Observation::BeforeCleanupSample { natural_reason, .. } = &event {
                initial_reason = *natural_reason;
            }
            #[cfg(windows)]
            if let capture::Observation::BeforeCleanupSample {
                leader_exited: true,
                natural_reason: "accounting-cap" | "live-member",
                ..
            } = &event
            {
                // Windows can finish tearing down Job members after the leader exits.
                let end = (std::time::Instant::now() + Duration::from_secs(2)).min(wall_deadline);
                while std::time::Instant::now() < end {
                    if !matches!(tree.complete_job_empty(), Ok(false)) {
                        break;
                    }
                    std::thread::sleep(
                        end.saturating_duration_since(std::time::Instant::now())
                            .min(Duration::from_millis(10)),
                    );
                }
            }
            if let capture::Observation::BeforeCleanup {
                natural_settlement,
                natural_reason: reason,
                ..
            } = &event
            {
                natural = *natural_settlement;
                natural_reason = *reason;
                #[cfg(windows)]
                if natural != Some(true)
                    && let Ok(members) = tree.job_member_diagnostics()
                {
                    job_details = format!("\nWindows Job members: {members}");
                }
            }
        },
        |index, bytes| {
            partial[index].extend_from_slice(bytes);
            crate::progress::completed(
                if index == 0 {
                    "vendor-stdout"
                } else {
                    "vendor-stderr"
                },
                bytes.len(),
            );
        },
    );
    let result = match result {
        Ok(output) => output,
        Err(error) => {
            eprintln!(
                "Vendor provisioning capture failed: {error}\nNatural settlement: {natural:?} ({initial_reason}, {natural_reason}){job_details}\nCaptured stdout:\n{}\nCaptured stderr:\n{}",
                diagnostic(&partial[0]),
                diagnostic(&partial[1])
            );
            return Err(error.into());
        }
    };
    if result.exit != 0 || natural != Some(true) {
        return Err(Box::new(VendorRefusal {
            diagnostic: format!(
                "Vendor provisioning command failed (exit={}, natural_settlement={natural:?}, reason={natural_reason}, initial_reason={initial_reason}){job_details}\nCaptured stdout:\n{}\nCaptured stderr:\n{}",
                result.exit,
                diagnostic(&result.stdout),
                diagnostic(&result.stderr)
            ),
            // A capture error returns above, including any unproved final
            // cleanup. Only a completed capture of a zero-exit command could
            // reach this retryable refusal.
            completed_nonempty_job: result.exit == 0
                && natural == Some(false)
                && natural_reason == "final-nonempty-tree",
            naturally_settled_exit: (natural == Some(true)).then_some(result.exit),
        }));
    }
    Ok(result)
}

#[derive(Debug)]
struct VendorRefusal {
    diagnostic: String,
    completed_nonempty_job: bool,
    naturally_settled_exit: Option<i32>,
}

impl std::fmt::Display for VendorRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.diagnostic)
    }
}

impl std::error::Error for VendorRefusal {}

// Capture has already settled the original owned process tree after this
// particular refusal. A replay-safe caller may start a fresh command.
fn retryable_natural_refusal(error: &(dyn std::error::Error + 'static)) -> bool {
    error
        .downcast_ref::<VendorRefusal>()
        .is_some_and(|failure| failure.completed_nonempty_job)
}

fn transfer(target: &Path, mut acquire: impl FnMut() -> Result<()>) -> Result<()> {
    let mut can_retry = true;
    loop {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(target)?;
        let Err(error) = acquire() else {
            return Ok(());
        };
        fs::remove_file(target)?;
        if !can_retry {
            return Err(error);
        }
        let Some(refusal) = error.downcast_ref::<VendorRefusal>() else {
            return Err(error);
        };
        let reason = if refusal.naturally_settled_exit == Some(CURL_PARTIAL_FILE) {
            "an incomplete curl response"
        } else if cfg!(windows) && refusal.completed_nonempty_job {
            "a refused natural Job observation"
        } else {
            return Err(error);
        };
        // Replay from an empty file after a proved cleanup. The new download
        // still has to settle and pass the pinned size and digest checks.
        can_retry = false;
        eprintln!("Retrying vendor download after {reason}: {error}");
    }
}

fn download(url: &str, target: &Path, expected: &str, limit: u64) -> Result<()> {
    if ![
        "https://files.pythonhosted.org/packages/",
        "https://registry.npmjs.org/playwright-core/-/",
        "https://registry.npmjs.org/patchright-core/-/",
        "https://github.com/daijro/",
        "https://codeload.github.com/daijro/camoufox/",
        "https://codeload.github.com/gorhill/uBlock/",
        "https://raw.githubusercontent.com/daijro/geoip-all-in-one/",
        "https://addons.mozilla.org/firefox/downloads/",
    ]
    .iter()
    .any(|prefix| url.starts_with(prefix))
        || url.chars().any(char::is_control)
        || expected.len() != 64
        || !expected
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        || target.exists()
    {
        return ci::fail("Invalid, unpinned or existing vendor download");
    }
    fs::create_dir_all(target.parent().ok_or("Download parent missing")?)?;
    transfer(target, || {
        execute(
            Command::new("curl")
                .args([
                    "--fail",
                    "--silent",
                    "--show-error",
                    "--location",
                    "--proto",
                    "=https",
                    "--proto-redir",
                    "=https",
                    "--connect-timeout",
                    "20",
                    "--max-time",
                    "600",
                    "--max-filesize",
                    &limit.to_string(),
                    "--output",
                ])
                .arg(target)
                .arg(url),
            630,
        )
        .map(|_| ())
    })?;
    if fs::metadata(target)?.len() > limit || ci::digest(target)? != expected {
        fs::remove_file(target)?;
        return ci::fail("Vendor download failed its pinned digest or size check");
    }
    Ok(())
}

/// Check the extracted transport's actual identity before invoking vendor code.
pub fn verify_driver(driver: &Path, version: &str, package: &str) -> Result<()> {
    let mut bytes = Vec::new();
    fs::File::open(driver.join("package/package.json"))?
        .take(65_537)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 65_536 || !driver.join("package/cli.js").is_file() {
        return ci::fail("Vendor SDK package is incomplete or exceeds its bound");
    }
    let manifest: Value = serde_json::from_slice(&bytes)?;
    if manifest["name"] != format!("{package}-core") || manifest["version"] != version {
        return ci::fail("Actual SDK package differs from its reviewed version");
    }
    Ok(())
}

// Vendor installers create framework links on macOS. Copy the contained target
// bytes while those links still exist, then replace each link itself. The
// stack rejects a link back to an ancestor instead of recursively copying it.
fn materialize(root: &Path, scratch: &Path) -> Result<()> {
    fn linked(path: &Path) -> Result<bool> {
        let metadata = fs::symlink_metadata(path)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return Ok(true);
            }
        }
        Ok(metadata.file_type().is_symlink())
    }
    fn collect(at: &Path, found: &mut Vec<PathBuf>, depth: usize) -> Result<()> {
        if depth > 128 {
            return ci::fail("Installed browser nesting exceeds its bound");
        }
        for entry in fs::read_dir(at)? {
            let path = entry?.path();
            if linked(&path)? {
                found.push(path);
            } else if path.is_dir() {
                collect(&path, found, depth + 1)?;
            }
        }
        Ok(())
    }
    fn copy(
        base: &Path,
        at: &Path,
        target: &Path,
        stack: &mut BTreeSet<PathBuf>,
        depth: usize,
    ) -> Result<()> {
        let source = fs::canonicalize(at)?;
        if depth > 128 || !source.starts_with(base) || !stack.insert(source.clone()) {
            return ci::fail("Installed browser link escapes or cycles within its root");
        }
        if source.is_file() {
            fs::create_dir_all(target.parent().ok_or("Materialization parent missing")?)?;
            fs::copy(&source, target)?;
        } else if source.is_dir() {
            fs::create_dir_all(target)?;
            for entry in fs::read_dir(&source)? {
                let entry = entry?;
                copy(
                    base,
                    &entry.path(),
                    &target.join(entry.file_name()),
                    stack,
                    depth + 1,
                )?;
            }
        } else {
            return ci::fail("Installed browser contains a nonregular link target");
        }
        stack.remove(&source);
        Ok(())
    }
    let base = fs::canonicalize(root)?;
    let mut links = Vec::new();
    collect(&base, &mut links, 0)?;
    for (index, path) in links.iter().enumerate() {
        let copy_at = scratch.join(format!("materialized-{index}"));
        copy(&base, path, &copy_at, &mut BTreeSet::new(), 0)?;
        #[cfg(windows)]
        {
            if path.is_dir() {
                fs::remove_dir(path)?;
            } else {
                fs::remove_file(path)?;
            }
        }
        #[cfg(not(windows))]
        fs::remove_file(path)?;
        fs::rename(&copy_at, path)?;
    }
    Ok(())
}

fn find(root: &Path, name: &str, depth: usize, matches: &mut Vec<PathBuf>) -> Result<()> {
    if depth > 128 {
        return ci::fail("Vendor resource nesting exceeds its bound");
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            find(&entry.path(), name, depth + 1, matches)?;
        } else if entry.file_type()?.is_file() && entry.file_name() == name {
            matches.push(entry.path());
        }
    }
    Ok(())
}

fn executable(root: &Path, name: &str, required_suffix: Option<&str>) -> Result<PathBuf> {
    let mut found = Vec::new();
    find(root, name, 0, &mut found)?;
    if let Some(suffix) = required_suffix {
        found.retain(|path| path.to_string_lossy().replace('\\', "/").ends_with(suffix));
    }
    if found.len() != 1 {
        return ci::fail("Vendor browser executable is absent or ambiguous");
    }
    Ok(found.remove(0))
}

fn portable(path: &Path) -> Result<String> {
    Ok(path
        .to_str()
        .ok_or("Vendor path is not UTF-8")?
        .replace('\\', "/"))
}

/// Provision the reviewed platform-specific drivers, browsers, complete patch /
/// addon source archives, notices and GeoIP database into an absent directory.
/// Returns the source-offer document for `prepare-resources` to inventory.
pub fn run(destination: &Path) -> Result<PathBuf> {
    if destination.exists() {
        return ci::fail("Provision destination already exists");
    }
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut staging =
        numera_core::storage::archive_paths::Staging::new(parent, ".numera-provision-")?;
    let root = staging.path()?.join("resources");
    fs::create_dir(&root)?;
    let result = provision(&root, staging.path()?);
    match result {
        Ok(()) => {
            if destination.exists() {
                return ci::fail("Provision destination appeared during acquisition");
            }
            fs::rename(&root, destination)?;
            staging.cleanup()?;
            Ok(destination.join("sources/SOURCE-OFFERS.json"))
        }
        Err(error) => {
            staging.cleanup()?;
            Err(error)
        }
    }
}

fn provision(root: &Path, scratch: &Path) -> Result<()> {
    let pins = pins()?;
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let node = if cfg!(windows) { "node.exe" } else { "node" };
    let mut offers = Vec::new();
    let mut node_versions = BTreeSet::new();
    for backend in ["playwright", "patchright", "camoufox", "cloak"] {
        println!("Provisioning pinned {backend} SDK transport");
        let pin = &pins["drivers"][backend];
        let archive_pin = &pin["platforms"][&platform];
        let archive = scratch.join(format!("{backend}-driver.whl"));
        download(
            text(archive_pin, "url")?,
            &archive,
            text(archive_pin, "sha256")?,
            256 * 1024 * 1024,
        )?;
        if fs::metadata(&archive)?.len()
            != archive_pin["size"].as_u64().ok_or("Wheel size missing")?
        {
            return ci::fail("Vendor SDK wheel differs from its reviewed size");
        }
        let driver = root.join("drivers").join(backend);
        extract(
            &archive,
            &driver,
            &format!("{}/driver/", text(pin, "wheel_package")?),
        )?;
        fs::remove_file(archive)?;
        if let Some(package) = pin.get("package_archive") {
            let archive = scratch.join(format!("{backend}-package.tgz"));
            download(
                text(package, "url")?,
                &archive,
                text(package, "sha256")?,
                32 * 1024 * 1024,
            )?;
            if fs::metadata(&archive)?.len()
                != package["size"].as_u64().ok_or("Package size missing")?
            {
                return ci::fail("Vendor SDK package differs from its reviewed size");
            }
            // This directory was created inside our unpublished staging root.
            // Replace only the carrier wheel's old package, retaining its exact
            // platform Node binary and the separately pinned official package.
            fs::remove_dir_all(driver.join("package"))?;
            extract(&archive, &driver.join("package"), "package/")?;
            fs::remove_file(archive)?;
        }
        verify_driver(&driver, text(pin, "version")?, text(pin, "wheel_package")?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(driver.join(node), fs::Permissions::from_mode(0o755))?;
        }
        let probe = || execute(Command::new(driver.join(node)).arg("--version"), 10);
        let output = match probe() {
            Err(error) if cfg!(windows) && retryable_natural_refusal(error.as_ref()) => {
                // This read-only probe can start a fresh owned process after
                // cleanup. Only the fresh probe's validated output is used.
                eprintln!(
                    "Retrying vendor Node version after a refused natural Job observation: {error}"
                );
                probe()?
            }
            result => result?,
        };
        let version = String::from_utf8(output.stdout)?.trim().to_owned();
        if !version.starts_with('v')
            || version[1..].split('.').count() != 3
            || version[1..]
                .split('.')
                .any(|part| part.parse::<u32>().is_err())
        {
            return ci::fail("Vendor Node version is malformed");
        }
        if node_versions.insert(version.clone()) {
            let component = if node_versions.len() == 1 {
                "node".to_owned()
            } else {
                format!("node-{version}")
            };
            offers.push(json!({"component":component,"version":version,"license":"MIT and Node.js component terms","source_url":format!("https://github.com/nodejs/node/tree/{version}"),"archive":null}));
        }
        offers.push(json!({"component":backend,"version":text(pin,"version")?,"license":"Apache-2.0","source_url":if backend=="patchright" {"https://github.com/Kaliiiiiiiiii-Vinyzu/patchright"} else {"https://github.com/microsoft/playwright"},"archive":null}));
    }
    // The native Camoufox port and browser have MPL terms; the copied driver's
    // Playwright source offer is separately retained above and in its notices.
    offers.retain(|offer| offer["component"] != "camoufox");
    let mut manifest = json!({});
    let browsers = root.join("browsers");
    fs::create_dir(&browsers)?;
    for backend in ["playwright", "patchright"] {
        println!("Provisioning {backend} Chromium with its matching vendor driver");
        let driver = root.join("drivers").join(backend);
        let cache = browsers.join(backend);
        execute(
            Command::new(driver.join(node))
                .arg(driver.join("package/cli.js"))
                .args(["install", "chromium", "--no-shell"])
                .env("PLAYWRIGHT_BROWSERS_PATH", &cache),
            900,
        )?;
        if cache.join(".links").exists() {
            fs::remove_dir_all(cache.join(".links"))?;
        }
        materialize(&cache, scratch)?;
        let name = if cfg!(windows) {
            "chrome.exe"
        } else if cfg!(target_os = "macos") {
            "Google Chrome for Testing"
        } else {
            "chrome"
        };
        let binary = if cfg!(target_os = "macos") {
            let mut candidates = Vec::new();
            for name in ["Chromium", "Google Chrome for Testing"] {
                find(&cache, name, 0, &mut candidates)?;
            }
            candidates.retain(|path| {
                portable(path).is_ok_and(|name| name.contains(".app/Contents/MacOS/"))
            });
            if candidates.len() != 1 {
                return ci::fail("Vendor macOS browser executable is absent or ambiguous");
            }
            candidates.remove(0)
        } else {
            executable(&cache, name, None)?
        };
        let registry: Value =
            serde_json::from_slice(&fs::read(driver.join("package/browsers.json"))?)?;
        let chromium = registry["browsers"]
            .as_array()
            .ok_or("Vendor browser registry missing")?
            .iter()
            .find(|entry| entry["name"] == "chromium")
            .ok_or("Vendor Chromium pin missing")?;
        manifest[backend] = json!({"executable":portable(binary.strip_prefix(&browsers)?)?,"sha256":ci::digest(&binary)?,"version":text(chromium,"browserVersion")?,"revision":chromium["revision"]});
        offers.push(json!({"component":if backend=="playwright" {"chromium"} else {"chromium-patchright"},"version":text(chromium,"browserVersion")?,"license":"BSD-3-Clause and Chromium component terms","source_url":format!("https://chromium.googlesource.com/chromium/src/+/{}",text(chromium,"browserVersion")?),"archive":null}));
    }
    println!("Provisioning pinned Camoufox browser and default addon");
    let os = if cfg!(windows) {
        "win"
    } else if cfg!(target_os = "macos") {
        "mac"
    } else {
        "lin"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    let pin = &pins["camoufox"]["platforms"][format!("{os}.{arch}")];
    let archive = scratch.join("camoufox.zip");
    download(
        text(pin, "url")?,
        &archive,
        text(pin, "sha256")?,
        2 * 1024 * 1024 * 1024,
    )?;
    let camo = browsers.join("camoufox");
    extract(&archive, &camo, "")?;
    fs::remove_file(archive)?;
    let binary = executable(
        &camo,
        if cfg!(windows) {
            "camoufox.exe"
        } else if cfg!(target_os = "macos") {
            "camoufox"
        } else {
            "camoufox-bin"
        },
        if cfg!(target_os = "macos") {
            Some("Contents/MacOS/camoufox")
        } else {
            None
        },
    )?;
    let assets = if cfg!(target_os = "macos") {
        binary
            .parent()
            .and_then(Path::parent)
            .ok_or("Camoufox resource directory missing")?
            .join("Resources")
    } else {
        camo.clone()
    };
    let addon = assets.join("addons/UBO");
    let addon_pin = &pins["addons"]["ublock-origin"];
    let addon_archive = scratch.join("ublock-origin.xpi");
    download(
        text(addon_pin, "url")?,
        &addon_archive,
        text(addon_pin, "sha256")?,
        32 * 1024 * 1024,
    )?;
    // Replace only the newly extracted, owned staging copy. The browser binary
    // keeps its official release hash; the addon has its independent digest and
    // matching GPL corresponding-source archive.
    fs::remove_dir_all(&addon)?;
    extract(&addon_archive, &addon, "")?;
    fs::remove_file(addon_archive)?;
    let addon_manifest: Value = serde_json::from_slice(&fs::read(addon.join("manifest.json"))?)?;
    if addon_manifest["version"] != text(addon_pin, "version")?
        || addon_manifest["browser_specific_settings"]["gecko"]["id"] != text(addon_pin, "id")?
    {
        return ci::fail("Pinned Camoufox addon source version differs");
    }
    manifest["camoufox"] = json!({"executable":portable(binary.strip_prefix(&browsers)?)?,"sha256":ci::digest(&binary)?,"version":"158.0.1","addons":[portable(addon.strip_prefix(&browsers)?)?]});
    fs::write(
        camo.join("version.json"),
        serde_json::to_vec_pretty(
            &json!({"version":"158.0.1","build":"beta.41","sha256":text(pin,"sha256")?}),
        )?,
    )?;
    let geo = &pins["geoip"];
    download(
        text(geo, "url")?,
        &camo.join("geoip/mmdb/geoip aio by daijro-combined.mmdb"),
        text(geo, "sha256")?,
        256 * 1024 * 1024,
    )?;
    manifest["_geoip"] = json!({"camoufox":"camoufox/geoip"});
    download(
        text(geo, "notice_url")?,
        &root.join("notices/geoip-aio.md"),
        text(geo, "notice_sha256")?,
        1024 * 1024,
    )?;
    for source in pins["sources"].as_array().ok_or("Pinned sources missing")? {
        download(
            text(source, "source_url")?,
            &root.join(member(text(source, "archive")?)?),
            text(source, "sha256")?,
            512 * 1024 * 1024,
        )?;
        let mut offer = source.clone();
        offer
            .as_object_mut()
            .ok_or("Source offer malformed")?
            .remove("sha256");
        offers.push(offer);
    }
    offers.extend([
        json!({"component":"firefox","version":"158.0.1","license":"MPL-2.0 and Firefox component terms","source_url":"https://archive.mozilla.org/pub/firefox/releases/158.0.1/source/firefox-158.0.1.source.tar.xz","archive":null}),
        json!({"component":"geoip-aio","version":text(geo,"version")?,"license":"Independent database attribution and share-alike terms; see notices/geoip-aio.md","source_url":"https://github.com/daijro/geoip-all-in-one","archive":null}),
    ]);
    fs::create_dir_all(root.join("sources"))?;
    fs::write(
        root.join("sources/SOURCE-OFFERS.json"),
        serde_json::to_vec_pretty(&offers)?,
    )?;
    fs::write(
        browsers.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    fs::write(
        root.join("notices/VENDOR-RESOURCES.txt"),
        "Vendor SDKs and browsers retain their packaged LICENSE, NOTICE and component credit files. Node.js: https://nodejs.org/en/about/previous-releases. Playwright/Patchright: Apache-2.0. Camoufox and its native port: MPL-2.0. uBlock Origin: GPL-3.0-or-later. Corresponding patch and addon sources are under sources/third-party; Firefox and Chromium source URLs are in sources/SOURCE-OFFERS.json. GeoIP data attribution: notices/geoip-aio.md. Cloak browser binaries are not included. No runtime application interpreter is installed.\n",
    )?;
    println!("Vendor bytes acquired and pinned; run prepare-resources to inventory this directory");
    Ok(())
}
