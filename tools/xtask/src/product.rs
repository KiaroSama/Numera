//! Build a native server and desktop product without invoking Python or npm.
//! These artifacts are deliberately unsigned. Existing signed release/update
//! publication remains the authority; this command neither publishes nor signs.
use crate::{
    artifact_identity::{BuildIdentity, compiler_artifact, hash},
    resources::{self, Receipt},
};
use serde_json::{Value, json};
use std::{
    env,
    error::Error,
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
#[path = "product_artifacts.rs"]
mod artifacts;
use artifacts::write_json;
pub use artifacts::{StageInputs, archive, inventory, stage};

pub struct Options {
    pub output: PathBuf,
    pub resources: Option<PathBuf>,
    pub server_only: bool,
    pub bundles: Option<String>,
}

impl Options {
    pub fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Self, Box<dyn Error>> {
        let output = PathBuf::from(args.next().ok_or("new output directory required")?);
        let mut resources = None;
        let mut no_bundled_browsers = false;
        let mut server_only = false;
        let mut bundles = None;
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--resources") if resources.is_none() => {
                    resources = Some(PathBuf::from(
                        args.next()
                            .ok_or("--resources requires an explicitly provisioned directory")?,
                    ))
                }
                Some("--no-bundled-browsers") if !no_bundled_browsers => no_bundled_browsers = true,
                Some("--server-only") if !server_only => server_only = true,
                Some("--bundles") if bundles.is_none() => {
                    bundles = Some(
                        args.next()
                            .and_then(|value| value.into_string().ok())
                            .ok_or("--bundles requires comma-separated native targets or none")?,
                    )
                }
                _ => return Err("unknown or duplicate build-product argument".into()),
            }
        }
        if server_only && bundles.is_some() {
            return Err("--bundles cannot be combined with --server-only".into());
        }
        if resources.is_some() == no_bundled_browsers {
            return Err(
                "provide exactly one of --resources <path> or --no-bundled-browsers".into(),
            );
        }
        Ok(Self {
            output,
            resources,
            server_only,
            bundles,
        })
    }
}

pub fn native_bundles(
    platform: &str,
    requested: Option<&str>,
) -> Result<Vec<String>, Box<dyn Error>> {
    let allowed: &[&str] = match platform {
        "linux" => &["appimage", "deb"],
        "windows" => &["msi", "nsis"],
        "macos" => &["app", "dmg"],
        _ => return Err("unsupported native desktop platform".into()),
    };
    let requested = match requested {
        Some(requested) => requested,
        // The full Windows browser bundle exceeds the NSIS installer limit.
        None if platform == "windows" => "msi",
        None => "all",
    };
    if requested == "none" {
        return Ok(Vec::new());
    }
    if requested == "all" {
        return Ok(allowed.iter().map(|target| (*target).into()).collect());
    }
    let mut result = Vec::new();
    for target in requested.split(',') {
        if !allowed.contains(&target) || result.iter().any(|entry| entry == target) {
            return Err(
                "bundle target is unsupported, duplicated or requires another native host".into(),
            );
        }
        result.push(target.to_owned());
    }
    Ok(result)
}

pub fn verify_source(root: &Path, identity: &BuildIdentity) -> Result<(), Box<dyn Error>> {
    let head = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(root)
        .output()?;
    if !head.status.success() || String::from_utf8(head.stdout)?.trim() != identity.source_sha {
        return Err("build source differs from the requested source SHA".into());
    }
    let dirty = Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=normal"])
        .current_dir(root)
        .output()?;
    if !dirty.status.success() || !dirty.stdout.is_empty() {
        return Err("native product packaging requires a clean tracked source tree".into());
    }
    let tree = Command::new("git")
        .args(["ls-tree", "-r", "-z", &identity.source_sha])
        .current_dir(root)
        .output()?;
    if !tree.status.success() {
        return Err("could not inventory exact tracked source".into());
    }
    for entry in tree
        .stdout
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        let entry = std::str::from_utf8(entry)?;
        let (metadata, path) = entry.split_once('\t').ok_or("invalid Git tree inventory")?;
        resources::public_path(path, false)?;
        if !metadata.starts_with("100644 blob ") && !metadata.starts_with("100755 blob ") {
            return Err(
                "source publication refuses unchecked links, submodules or non-files".into(),
            );
        }
    }
    Ok(())
}

pub fn verify_identity(
    identity: &BuildIdentity,
    info: &Value,
    component: &str,
) -> Result<(), Box<dyn Error>> {
    if info["schema"] != 1
        || info["owner"] != "KiaroSama"
        || info["product"] != "Numera Browser"
        || info["version"] != env!("CARGO_PKG_VERSION")
        || info["source_sha"] != identity.source_sha
        || info["generation"] != identity.generation
    {
        return Err("compiled product identity differs from the packaging job".into());
    }
    if component != "desktop"
        && (info["application_runtime"] != "native" || info["acceptance"] != false)
    {
        return Err("product build refused a candidate/foreign runtime identity".into());
    }
    if component == "browser-runtime" && info["component"] != "browser-runtime" {
        return Err("browser runtime component identity is incorrect".into());
    }
    if component == "desktop" && info.get("acceptance").is_some_and(|value| value != false) {
        return Err("product build refused an acceptance-only desktop".into());
    }
    Ok(())
}

fn inspect(
    identity: &BuildIdentity,
    executable: &Path,
    component: &str,
) -> Result<(), Box<dyn Error>> {
    let output = Command::new(executable)
        .arg("--build-info")
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() || output.stdout.len() > 4096 {
        return Err("built executable refused its identity".into());
    }
    verify_identity(
        identity,
        &serde_json::from_slice(&output.stdout)?,
        component,
    )
}

fn cargo() -> OsString {
    env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

pub fn build(root: &Path, options: Options) -> Result<(), Box<dyn Error>> {
    if options.output.exists() {
        return Err("output directory must not already exist".into());
    }
    let identity = BuildIdentity::from_environment()?;
    verify_source(root, &identity)?;
    let bundles = native_bundles(&identity.platform, options.bundles.as_deref())?;
    let receipt = options
        .resources
        .as_deref()
        .map(|path| Receipt::validate(path, &identity).map(|receipt| (path, receipt)))
        .transpose()?;
    if !options.server_only {
        let cli = Command::new(cargo())
            .args(["tauri", "--version"])
            .current_dir(root)
            .output()?;
        if !cli.status.success()
            || !String::from_utf8_lossy(&cli.stdout)
                .split_whitespace()
                .any(|part| part.starts_with("2."))
        {
            return Err("desktop builds require an explicitly installed cargo-tauri 2.x CLI and native platform SDKs; use --server-only to build the server".into());
        }
    }
    let dashboard = Command::new(cargo())
        .args([
            "run",
            "--manifest-path",
            "dashboard/Cargo.toml",
            "--locked",
            "--bin",
            "dashboard-build",
            "--",
            "--release",
        ])
        .current_dir(root)
        .status()?;
    if !dashboard.success() {
        return Err("Rust dashboard/WASM build failed (provision wasm32-unknown-unknown and the locked wasm-bindgen CLI)".into());
    }
    verify_dashboard(&root.join("dashboard/dist"), &identity)?;
    let built = Command::new(cargo())
        .env("PLAYWRIGHT_SKIP_DRIVER_DOWNLOAD", "1")
        .args([
            "build",
            "--manifest-path",
            "engine-rust/Cargo.toml",
            "--locked",
            "--release",
            "--features",
            "native-product,native-browser",
            "--bin",
            "numera-engine",
            "--bin",
            "numera-browser-runtime",
            "--message-format=json",
        ])
        .current_dir(root)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .output()?;
    if !built.status.success() {
        return Err("native product/SDK runtime compilation failed".into());
    }
    let engine = compiler_artifact(&built.stdout, "numera-engine")?;
    let browser = compiler_artifact(&built.stdout, "numera-browser-runtime")?;
    inspect(&identity, &engine, "engine")?;
    inspect(&identity, &browser, "browser-runtime")?;
    // Verify again after compilation; a changed source must not get the old SHA.
    verify_source(root, &identity)?;
    if let Some(parent) = options.output.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir(&options.output)?;
    let result = build_inner(
        root,
        &options,
        &identity,
        receipt.as_ref().map(|(path, receipt)| (*path, receipt)),
        &engine,
        &browser,
        &bundles,
    );
    if let Err(error) = result {
        return Err(rollback_failed_build(root, &options.output, error));
    }
    println!(
        "Built unsigned native {} at {}. Release signing and acceptance remain required.",
        if options.server_only {
            "server"
        } else {
            "server and desktop"
        },
        options.output.display()
    );
    Ok(())
}

/// The cause remains authoritative even when retaining evidence or removing an
/// exclusively created failed product also fails.
pub fn rollback_failed_build(root: &Path, output: &Path, cause: Box<dyn Error>) -> Box<dyn Error> {
    match crate::product_diagnostics::preserve_failure(root, output) {
        Ok(paths) => {
            for path in paths {
                eprintln!("Retained failed Tauri diagnostic: {}", path.display());
            }
        }
        Err(error) => eprintln!("product diagnostic retention failed: {error}"),
    }
    // Exclusively created by build; no existing user output can be removed.
    if let Err(error) = fs::remove_dir_all(output) {
        eprintln!("product build cleanup failed: {error}");
    }
    cause
}

pub fn verify_dashboard(dashboard: &Path, identity: &BuildIdentity) -> Result<(), Box<dyn Error>> {
    if !dashboard.join("index.html").is_file() || !dashboard.join("assets").is_dir() {
        return Err("Rust dashboard requires index.html and assets".into());
    }
    let provenance: Value = serde_json::from_slice(&fs::read(dashboard.join("ci-source.json"))?)?;
    if provenance["source_sha"] != identity.source_sha
        || provenance["version"] != env!("CARGO_PKG_VERSION")
        || provenance["runtime"] != "rust-wasm32"
        || provenance["source_dirty"] != false
    {
        return Err("Rust dashboard provenance differs from the exact product source".into());
    }
    let wasm = resources::files(&dashboard.join("assets"))?
        .iter()
        .any(|path| {
            path.extension()
                .is_some_and(|extension| extension == "wasm")
        });
    if !wasm {
        return Err("Rust dashboard WASM asset is missing".into());
    }
    Ok(())
}

fn source_archive(
    root: &Path,
    output: &Path,
    identity: &BuildIdentity,
) -> Result<PathBuf, Box<dyn Error>> {
    let path = output.join(format!("numera-source-{}.zip", identity.source_sha));
    let source = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    let status = Command::new("git")
        .args(["archive", "--format=zip", &identity.source_sha])
        .current_dir(root)
        .stdout(source)
        .status()?;
    if !status.success() {
        return Err("matching tracked source archive failed".into());
    }
    Ok(path)
}

fn build_inner(
    root: &Path,
    options: &Options,
    identity: &BuildIdentity,
    vendor: Option<(&Path, &Receipt)>,
    engine: &Path,
    browser: &Path,
    bundles: &[String],
) -> Result<(), Box<dyn Error>> {
    let source = source_archive(root, &options.output, identity)?;
    let stage_path = options.output.join("Numera Browser");
    stage(
        &stage_path,
        &StageInputs {
            root,
            source: &source,
            dashboard: &root.join("dashboard/dist"),
            vendor,
            engine,
            browser,
            identity,
        },
    )?;
    let server_name = format!(
        "numera-server-{}-{}-{}.zip",
        identity.platform, identity.architecture, identity.source_sha
    );
    archive(
        &stage_path.join("engine"),
        &options.output.join(server_name),
        "Numera Browser",
    )?;
    if !options.server_only {
        build_desktop(root, options, identity, bundles, &stage_path)?;
        inventory(&stage_path)?;
        let desktop_name = format!(
            "numera-desktop-{}-{}-{}.zip",
            identity.platform, identity.architecture, identity.source_sha
        );
        archive(
            &stage_path,
            &options.output.join(desktop_name),
            "Numera Browser",
        )?;
    }
    // Exact build inputs must still match when the source receipt is finalized.
    verify_source(root, identity)?;
    let mut assets = Vec::new();
    for entry in fs::read_dir(&options.output)? {
        let path = entry?.path();
        if path.is_file() {
            assets.push(json!({"name":path.file_name().and_then(|name| name.to_str()), "size":fs::metadata(&path)?.len(), "sha256":hash(&path)?}));
        }
    }
    assets.sort_by_key(|asset| asset["name"].as_str().unwrap_or("").to_owned());
    write_json(
        &options.output.join("distribution.json"),
        &json!({"schema":1, "identity":identity, "application_runtime":"native", "signing":"unsigned", "release_authorized":false, "assets":assets}),
    )?;
    let mut checksums = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(options.output.join("SHA256SUMS"))?;
    for asset in &assets {
        writeln!(
            checksums,
            "{}  {}",
            asset["sha256"].as_str().ok_or("asset digest missing")?,
            asset["name"].as_str().ok_or("asset name missing")?
        )?;
    }
    writeln!(
        checksums,
        "{}  distribution.json",
        hash(&options.output.join("distribution.json"))?
    )?;
    checksums.sync_all()?;
    Ok(())
}

/// Linux deployment tools rewrite ELF files below usr/lib. Vendor trees are
/// immutable data for our separately launched engine and belong in usr/share.
pub fn desktop_bundle_resources(
    platform: &str,
    runtime: &Path,
    product: &str,
) -> io::Result<Value> {
    if product.is_empty()
        || matches!(product, "." | "..")
        || product
            .chars()
            .any(|character| character.is_control() || matches!(character, '/' | '\\'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Desktop product resource name must be one component",
        ));
    }
    let source = runtime.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Desktop resource path is not Unicode",
        )
    })?;
    match platform {
        "linux" => {
            let files = serde_json::Map::from_iter([(
                format!("/usr/share/{product}/engine"),
                json!(source),
            )]);
            // Tauri appends its GTK/WebKit dependencies to this explicit list.
            // The separately launched Node runtime also needs libatomic.so.1.
            Ok(
                json!({"resources":{},"linux":{"appimage":{"files":files},"deb":{"files":files,"depends":["libatomic1"]}}}),
            )
        }
        "macos" | "windows" => Ok(
            json!({"resources":serde_json::Map::from_iter([(source.to_owned(),json!("engine/"))])}),
        ),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Unsupported native desktop resource platform",
        )),
    }
}

/// Resolve the actual file identity using a path external installer tools can
/// consume. WiX3 rejects Rust's Windows verbatim prefix even for short paths.
pub fn desktop_tool_path(path: &Path) -> io::Result<PathBuf> {
    let path = dunce::canonicalize(path)?;
    #[cfg(windows)]
    if !matches!(
        path.components().next(),
        Some(std::path::Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::UNC(..))
    ) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Native desktop bundling requires a canonical Windows path compatible with WiX",
        ));
    }
    Ok(path)
}

fn build_desktop(
    root: &Path,
    options: &Options,
    identity: &BuildIdentity,
    bundles: &[String],
    stage: &Path,
) -> Result<(), Box<dyn Error>> {
    let work = options.output.join(".desktop-build");
    fs::create_dir(&work)?;
    let work = desktop_tool_path(&work)?;
    let config = work.join("tauri.product.json");
    let runtime = desktop_tool_path(&stage.join("engine"))?;
    let shell_config: Value =
        serde_json::from_slice(&fs::read(root.join("desktop/src-tauri/tauri.conf.json"))?)?;
    let product = shell_config["productName"]
        .as_str()
        .ok_or("Desktop product name missing")?;
    let mut bundle = desktop_bundle_resources(&identity.platform, &runtime, product)?;
    bundle["targets"] = json!(bundles);
    write_json(&config, &json!({"bundle":bundle}))?;
    let mut build = Command::new(cargo());
    build
        .args(["tauri", "build", "--ci", "--verbose", "--config"])
        .arg(&config)
        .current_dir(root.join("desktop"))
        .env("CARGO_TARGET_DIR", work.join("target"));
    if identity.platform == "windows" {
        for key in [
            "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS",
            "CARGO_TARGET_AARCH64_PC_WINDOWS_MSVC_RUSTFLAGS",
        ] {
            let mut flags = env::var_os(key).unwrap_or_default();
            if !flags
                .to_string_lossy()
                .contains("target-feature=+crt-static")
            {
                if !flags.is_empty() {
                    flags.push(" ");
                }
                flags.push("-C target-feature=+crt-static");
            }
            build.env(key, flags);
        }
    }
    // Product artifacts are unsigned. Ambient credentials must not turn an
    // explicitly unsigned build into a signing/notarization operation.
    for secret in [
        "NUMERA_RELEASE_SIGNING_KEY",
        "NUMERA_CODE_SIGNING_PFX",
        "NUMERA_CODE_SIGNING_PASSWORD",
        "TAURI_SIGNING_PRIVATE_KEY",
        "TAURI_SIGNING_PRIVATE_KEY_PATH",
        "TAURI_SIGNING_PRIVATE_KEY_PASSWORD",
        "APPLE_CERTIFICATE",
        "APPLE_CERTIFICATE_PASSWORD",
        "APPLE_ID",
        "APPLE_PASSWORD",
        "APPLE_TEAM_ID",
        "APPLE_API_KEY",
        "APPLE_API_ISSUER",
        "APPLE_API_KEY_PATH",
        "APPLE_SIGNING_IDENTITY",
    ] {
        build.env_remove(secret);
    }
    if bundles.is_empty() {
        build.arg("--no-bundle");
    } else {
        build.arg("--bundles").arg(bundles.join(","));
    }
    crate::product_diagnostics::execute(root, &mut build, &work.join("tauri-build.log"))
        .map_err(|error| io::Error::other(error.to_string()))?;
    let output = work.join("target/release");
    let (artifact, staged) = match identity.platform.as_str() {
        "windows" => ("Numera Browser.exe", "Numera Browser.exe"),
        "macos" => ("Numera Browser", "numera"),
        _ => ("Numera Browser", "Numera Browser"),
    };
    let mut shell = output.join(artifact);
    if matches!(identity.platform.as_str(), "windows" | "linux") && !shell.is_file() {
        shell = output.join(if identity.platform == "windows" {
            "numera.exe"
        } else {
            "numera"
        });
    }
    inspect(identity, &shell, "desktop")?;
    resources::copy_file(&shell, &stage.join(staged))?;
    let bundle_root = work.join("target/release/bundle");
    for target in bundles {
        let directory = bundle_root.join(match target.as_str() {
            "app" => "macos",
            other => other,
        });
        if !directory.is_dir() {
            return Err(format!("Tauri did not produce the requested {target} artifact").into());
        }
        let entries = fs::read_dir(&directory)?.collect::<Result<Vec<_>, _>>()?;
        let mut found = false;
        for entry in entries {
            let path = entry.path();
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or("bundle filename is not Unicode")?;
            let matches = match target.as_str() {
                "app" => name.ends_with(".app"),
                "dmg" => name.ends_with(".dmg"),
                "deb" => name.ends_with(".deb"),
                "appimage" => name.ends_with(".AppImage"),
                "msi" => name.ends_with(".msi"),
                "nsis" => name.ends_with(".exe"),
                _ => false,
            };
            if !matches {
                continue;
            }
            found = true;
            let destination = options.output.join(format!(
                "numera-{}-{}-{name}",
                identity.platform, identity.architecture
            ));
            if path.is_dir() {
                archive(&path, &destination.with_extension("app.zip"), name)?;
            } else {
                resources::copy_file(&path, &destination)?;
            }
        }
        if !found {
            return Err(format!("Tauri did not emit a completed {target} bundle").into());
        }
    }
    fs::remove_dir_all(&work)?;
    Ok(())
}

#[cfg(test)]
#[allow(dead_code)] // These helpers are called by the maintained six binary tests.
#[path = "product_tests.rs"]
pub(crate) mod tests;
