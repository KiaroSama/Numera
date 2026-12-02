# Reviewed SHA-2 dependency correction — 2026-12-02

Baseline: `afea088c7ac0b72f9ed48adb9e1f56f2c48dee3e` (Numera Browser 0.39.0). Verification used pinned Rust 1.100.1 on Linux x64.

## Reproduction and scope

Online `cargo update --dry-run --verbose` failed for both `browser-page-rust` and `tools/security-scan`: their exact `sha2 = "=0.11.2"` requirements selected a yanked release. The upstream [SHA-2 changelog](https://github.com/RustCrypto/hashes/blob/9efc7ca3478f4618751e7ad3391f86e774d753f1/sha2/CHANGELOG.md) identifies 0.11.2 as yanked and describes 0.11.3's architecture/backend corrections. The registry package keeps the same public API, features and Rust 1.88 minimum as 0.11.2.

The patch updates SHA-2 to 0.11.3 in the engine, desktop, browser-page compiler, verification tooling and isolated security bootstrap manifests and lockfiles. Both package-specific optimization selectors follow the new version. The historical source-acceptance test retains its identity and assertions, with only the expected selector version changed. Existing SHA-2 0.10.9 transitive dependencies remain intact; unrelated dependency updates are excluded.

All five affected lockfiles use the same [registry package](https://crates.io/crates/sha2/0.11.3) checksum:

```text
820083d430c52864bf834423fc988cbcf61685d6f9d22a765a64e3f6cfe3521c
```

The Gitleaks workflow's trusted security-bootstrap manifest and lockfile hashes were recomputed and independently matched against the changed files. Scanner source, rules, archive pins and execution policy are unchanged. A repository search found no remaining SHA-2 0.11.2 requirement, lockfile entry, package selector or old package checksum.

## Browser receipt reproducibility

The first regeneration used the official prebuilt wasm-bindgen 0.2.129 CLI. Its output included `0.2.129 (165586f85)` in the WASM producers custom section, whereas the Cargo-installed CLI used by CI records `0.2.129`. Three prebuilt runs were deterministic, and an in-memory comparison isolated the entire binding-hash difference to that producer metadata. No receipt hash was edited to accommodate the difference.

The final artifact and receipt were regenerated with `wasm-bindgen-cli` installed using `cargo install wasm-bindgen-cli --version 0.2.129 --locked`, plus the existing pinned Binaryen 133 executable. The existing build target was reused after checking available disk space. These repository commands both exited 0, first generating and then independently verifying the exact artifact and receipt:

```bash
cargo run --manifest-path browser-page-rust/Cargo.toml --offline --locked --bin browser-page-build -- --bindgen /tmp/numera-locked-tools/bin/wasm-bindgen --wasm2js /tmp/numera-audit-tools/wasm2js
cargo run --manifest-path browser-page-rust/Cargo.toml --offline --locked --bin browser-page-build -- --check --bindgen /tmp/numera-locked-tools/bin/wasm-bindgen --wasm2js /tmp/numera-audit-tools/wasm2js
```

Both used `CARGO_TARGET_DIR=/tmp/numera-dependency-target` and `CARGO_NET_OFFLINE=true`. The final receipt changes only the browser-page `Cargo.toml` and `Cargo.lock` source hashes. All 11 source hashes and the generated artifact's hash and size were independently validated.

- `runtime.js`: unchanged, 481662 bytes; SHA-256 `509c7edf5bc9fb8740e4be9b0bf37ce455208c0424ca3b5f7d1d4db148d085b8`.
- Binding WASM: restored to baseline SHA-256 `d7a7a8fd99def2c71e50ceda39dd2e93a69e11cbb1301fed01857cd4b164de6a`.
- Input WASM, generated glue, compiled JavaScript and compiler policy fields: unchanged.

## Executed checks and limits

| Check | Observed result |
| --- | --- |
| Online browser-page `cargo update --dry-run` | Exit 0; no yanked-pin error. Proposed five unrelated transitive patch updates without writing the lockfile. None were included. |
| Online security-bootstrap `cargo update --dry-run` | Exit 0; no yanked-pin error. |
| `cargo test --manifest-path tools/security-scan/Cargo.toml --locked` | Exit 0; compilation and the empty test harness succeeded, with 0 test cases. This does not establish a completed history scan. |
| `cargo test --manifest-path tools/xtask/Cargo.toml --locked --no-fail-fast -- --test-threads=2` | 779 passed, 1 failed, 0 ignored; exit 101. The historical profile selector test and dependency regressions passed. |
| Exact browser artifact/receipt rebuild, trusted bootstrap hashes, stale-pin search and `git diff --check` | Passed. |

The remaining tooling failure is `migration::migration_temp_owned`, whose Linux fixture binds a Unix-domain socket. This hosted environment rejected that operation with `EPERM` / `PermissionDenied` (code 1). It is not counted as a pass. The original baseline also encountered this restriction; moving the checkout to a shorter temporary path resolved nine separate baseline path-limit failures without changing their tests. No test identity, platform condition or assertion was removed to obtain these results.

## Required review and CI

Require fresh results for the final PR commit from Native CI, including source coverage, static/strict Clippy, the exact browser receipt rebuild, supported-platform functional tests and the existing dependency regressions. The full tooling suite must run on a host that supports its Unix socket fixture. Preserve the Gitleaks history scan, public dependency delta review and advisory checks for every authoritative Rust lockfile, plus desktop production contracts and the existing required aggregate. Local evidence does not replace those gates or establish Windows/ARM execution.

Owner review must follow the repository Rules, hooks and prescribed Spec Kit chain. Private checks are not represented as executed here. This dependency correction does not authorize merge, closure or release publication.
