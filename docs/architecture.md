# Architecture

Numera Browser 0.39.0 implements its manager, browser preparation, dashboard,
desktop shell and build tools in Rust. Tauri hosts the Rust/WASM dashboard in the
OS WebView. A full server package serves that dashboard over HTTP; a CLI-only
archive has no dashboard assets.

[PR #76](https://github.com/KiaroSama/Numera-Browser/pull/76) merged the native
rewrite. The [verification record](rust-rewrite.md) distinguishes historical
cutover evidence from current release checks.

## Product and runtime boundary

GoLogin manages browser profiles and starts Orbita when the user runs a profile.
Orbita is its Chromium-based browser. GoLogin records the browser version per
profile and stores browser binaries separately from profile data. Numera uses
the same division of responsibilities while retaining local ownership and
explicit consent for downloads. [Browser profiles](https://support.gologin.com/en/articles/14853788-what-is-a-browser-profile) · [Orbita](https://support.gologin.com/en/articles/14853789-orbita-browser) · [App and browser updates](https://support.gologin.com/en/articles/15451176-gologin-app-and-orbita-browser-updates)

| Part | Responsibility |
|---|---|
| Numera Browser and its `numera-engine` service | Store profile settings and select a backend. Own each session from admission through shutdown. Manage browser resources and compatible update offers. |
| `numera-browser-runtime` | Worker launched by the manager. Translate admitted settings to the selected SDK, report readiness, and close the owned browser and driver. |
| Browser executable | Render pages, execute web code and use the persistent directory assigned to that profile. Current builds use compatible third-party Chromium and Firefox binaries. |
| Numera Core Browser | Separate provider boundary (`numera_core_v2`, NCB-2 major 2). The manager reports `missing`, `incompatible` or `installed`; no Core executable ships with this release. A selected Core provider never falls back to legacy preparation. |

The `numera-core` Cargo package in this repository provides the manager's shared
Rust library for the CLI, service and worker.

## Components

| Component | Responsibility |
|---|---|
| `engine-rust/src/bin/engine.rs` | Manager entry point for the native CLI, HTTP server and MCP. |
| `engine-rust/src/http/` | Axum routes, authentication, request bounds, dashboard serving and session operations. |
| `engine-rust/src/cli/` | Profile, proxy, settings, vault, job and import/export commands. |
| `engine-rust/src/storage/` | Compatible persisted JSON, data-root selection, file locks, atomic replacement and archives. |
| `engine-rust/src/vault/` | Credential encryption, descriptors, journaled transitions and recovery. |
| `engine-rust/src/browser/` | Launch admission, settings, persistent profiles, proxy relay and framed worker management. |
| `engine-rust/src/browser/sdk/` | Native browser preparation and the vendor automation protocol. |
| `browser-page-rust/` | Rust browser-realm identity and probes, with checked compiler-generated runtime assets. |
| `engine-rust/src/ownership/` | Process-tree ownership, readiness, output capture, claims and cleanup evidence. |
| `engine-rust/src/network/` | Proxy checks, extension acquisition, diagnostics and bounded network transports. |
| `engine-rust/src/integrations/` | Optional Scrapling worker supervision, bounded extraction and independent runtime updates. |
| `dashboard/` | Rust components and state compiled to WASM, plus native and real-browser tests. |
| `desktop/src-tauri/` | Window, owned engine lifecycle, signed-update verification and activation. |
| `tools/xtask/` | Rust CI, vendor provisioning, artifact receipts, packaging and release validation. |

## Browser launch

A profile chooses a coherent identity, backend, persistent browser directory and
proxy configuration. Validation checks the relationships between OS, browser,
locale, timezone, screen, hardware and network settings before launch.

The application acquires the profile's durable session claim, prepares admitted
options and starts `numera-browser-runtime` inside an owned process tree. The
worker translates these options into the vendor protocol. It starts an explicitly
provisioned Node driver and opens a persistent context. Each backend retains its
own compatible SDK and browser resources.

Playwright and Patchright use context options, initialization scripts and CDP
identity metadata on existing and new pages. Chromium controls the timing of
Client Hints after `Accept-CH`; Safari identities suppress Chromium hints.
Camoufox uses its own Firefox identity, Bayesian model, locale/GeoIP preparation,
WebGL data and packaged font capabilities. Cloak retains its vendor license,
exclusive seed and backend-specific launch policy. A configured driver alone
never establishes that the corresponding browser is installed. Camoufox rejects
Android and mobile profiles rather than substituting a desktop OS. Encapsulated
identity metadata persists per profile across launches and can be regenerated
explicitly for a stopped profile.

The Camoufox capability report covers each known profile fingerprint field.
It distinguishes generated or derived settings from Manager options that are
not forwarded to this backend, and gives a reason for each partial or unsupported
field. These are launch capability dispositions, not observed page values.

Camoufox replay is bound to its supported identity-generator version, selected
Firefox major and build metadata, property schema, compiled model/catalog data,
font configuration, and host OS/architecture. An older record without this
generation, an unknown generator, or a changed generation requires explicit
regeneration; launch preserves the existing identity instead of silently
replacing it. Inspect it with `profiles identity show <id> --json`, then use
`profiles identity regenerate <id> --json` for a stopped profile. Inspection
marks old or unsupported generation records as `requires_migration`; runtime
compatibility is checked again against the selected resources at launch.
Compatible backup/restore retains the record. A different host platform or
engine/security build can require regeneration after restore. These metadata
and preparation-input checks do not authenticate an external browser binary or
guarantee that ambient GPU, system fonts, or every observable browser surface
remains unchanged across machines and upgrades.

An `https://` upstream proxy requires TLS with certificate and hostname checks
before the relay sends `CONNECT` or proxy credentials. `NUMERA_HTTPS_PROXY_CA_PEM`
adds an optional private proxy CA bundle. A TLS failure does not fall back to
plaintext or a direct connection.

The application and worker exchange bounded, versioned JSON frames. Navigation,
routes, cookies, mouse input and evaluation retain their typed semantics. BigInt
and 64-bit arrays retain integer values; cyclic, non-finite or oversized values
are refused. The worker acknowledges closure after context and driver cleanup.
Vendor errors are sanitized before crossing this boundary.

The browser engine and unmodified vendor Node SDK are third-party dependencies.
The repository does not reimplement Chromium, Firefox, Node or the vendor
JavaScript protocol server in Rust. Browser-injected script and WASM glue are
generated runtime assets. [Provisioning](../tools/xtask/README.md) explicitly
acquires reviewed vendor bytes; ordinary Cargo builds do not install browsers.

Browser identity and probe logic is authored in `browser-page-rust`. Locked Rust
and wasm-bindgen builds produce WASM, which pinned Binaryen translates into the
checked JavaScript factory embedded by the native engine. This avoids compiling
WASM inside pages whose CSP forbids it. The generated artifact has source and
compiler receipts and a required regeneration check. Strict-CSP browser tests
verify identity before the first page script while ordinary `eval`, `Function`
and WASM compilation remain blocked. The SDK's 1 MiB frame limit is unchanged.

Minimal platform bindings connect the Rust components to their WebViews. The
Tauri updater's initialization binding publishes its endpoint/token only to the
expected top-level origin; updater authorization, requests and state are Rust.
The dashboard sends its saved or changed theme through that authenticated,
origin-pinned loopback bridge. Tauri applies the choice to the native Windows
titlebar without enabling global Tauri IPC.

## Extraction and product workflows

The Rust manager supervises the optional Scrapling process separately from the
browser driver. Scrapling 0.5.2 extracts bounded HTML from a selected page in a
running profile and checks its session generation and origin. CDP attach is
limited to Playwright, Patchright and CloakBrowser. Camoufox uses the parser.
The independent updater pins a runtime for each
extraction, verifies a candidate before activation and retains a known-good
version for recovery.

Saved workflows have revisions. A run can bind a profile to an open page
without saving that page reference in the definition. History stores outcomes
and typed failures. With explicit retention, a separate, expiring store holds
bounded results for preview and JSON or CSV export. The dashboard can request
cancellation while a background extraction run is active.

## Ownership and shutdown

Windows uses nested Job objects with kill-on-close ownership. Unix uses owned
process groups and platform-specific observations; a leader's exit alone does
not prove that its descendants have exited. Linux observations distinguish live
members from zombies. macOS observations use the platform's native process
information rather than inventing Linux `/proc` results.

On POSIX, a vendor SDK's detached browser enters through the native worker's
exec entry. It records its PID, birth identity and process group in the session
receipt before executing the browser. Settlement stops the worker first, then
the recorded browser groups. Incomplete evidence retains the claim. Windows
continues to use the original retained Job handles.

Durable claims include tree identity and session ownership. An unreadable claim,
unknown tree kind or uncertain observation remains owned. Status, stop, deletion,
background jobs and updater admission use that same rule. The project never
silently falls back to killing only a launcher or clears a claim merely because
a process lookup failed.

Preparation may run concurrently; ownership acquisition and claim registration
are serialized only at the actual spawn boundary. Stdout and stderr use bounded
readers whose handles remain retained until joined. Cleanup settles separately
reported units, proves tree emptiness, drains output and joins I/O within its
budget. Failure retains the evidence and pending handles for a later retry.
Server shutdown includes finite probes, background work, sessions and retained
adapter I/O. Unknown cleanup is an error, even after a successful exit code.

## Persistence and vault

Data-root precedence is an explicit path, `NUMERA_DATA_DIR`, a writable portable
`data/`, the home directory's `.numera`, then the legacy `.persona` location.
First-run import copies an older installation; it never moves or overwrites it.

Mutations share thread ownership and operating-system file locks. One deadline
covers both lock layers. Writes use a staged, durable replacement; readers retain
compatible views of older records without rewriting them. Archive import checks
paths, links, bounds and ownership before committing data.

The vault encrypts stored proxy credentials rather than all browser files.
Descriptor validation, journals and transition recovery prevent a partially
completed enable or rotation from being treated as complete. A matching salt
alone does not prove that the stored records belong to the new generation.
Failures retain their structured cause codes and recoverable state.

## HTTP, dashboard and desktop

The Axum API binds to loopback by default. Keep it private and use bearer
authentication when serving other clients. `GET /api/ready` reports readiness
without credentials; `POST /api/mcp` always requires a bearer. CORS controls
browser access across origins and does not replace authentication. Rust handlers
bound request bodies and validate profile writes. Browser-backed probes own their
work from admission through cleanup.

The dashboard uses the same API from a browser or Tauri WebView. An unavailable
API is distinguished from an authenticated live connection. The Rust development
server proxies `/api` while serving a local frontend build.

The desktop starts its own engine on a free loopback port, verifies readiness and
retains native ownership. Closing the window requests graceful shutdown, then
settles the complete owned tree. Portable updates verify signed metadata and
artifact hashes, preserve mutable data and defer activation while work is active
or its ownership is uncertain. [Update details](updates.md) describe the trust and
rollback boundaries.

## Builds and verification

[Native CI](../.github/workflows/native-ci.yml) builds the engine and worker
independently on Windows and Linux, on x64 and arm64. Product jobs build the
Rust/WASM dashboard, Tauri installers and portable archives. A CLI-only archive
contains the manager and browser worker without desktop or dashboard assets.
Full product packages record their source, generation, components, resources,
notices and checksums. Unsigned CI artifacts are not releases.

Run `cargo run --manifest-path tools/xtask/Cargo.toml --locked --` from the
repository root followed by the build-tool command. The workflows set
`PLAYWRIGHT_SKIP_DRIVER_DOWNLOAD=1`; set it in the shell for local source builds.
See the [build-tool README](../tools/xtask/README.md) for arguments and prerequisites.

The original suite inventory is frozen in `rust-test-baseline.json`: 3,418 source
cases and 195 dashboard cases in 26 suites. The 294 preexisting native cases are
also retained. Port maps identify individual Rust cases, original test kinds and
platform applicability. Fixed characterization data records observed historical
behavior; live process, browser, fault and mutation assertions still execute real
Rust production paths. A fixture inventory or a compilation result is not proof
that those acceptance checks passed.
