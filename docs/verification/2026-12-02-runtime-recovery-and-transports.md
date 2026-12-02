# Runtime recovery and transport verification — 2026-12-02

Baseline: `afea088c7ac0b72f9ed48adb9e1f56f2c48dee3e` (0.39.0). This patch completes the previously reported first-install recovery and isolated-HTTP classification gaps, plus two native command dispatch omissions reproduced while checking the same public transports.

## First-install recovery

An unsupported or malformed Python bootstrap could leave the reviewed Scrapling version in `blocked_candidates` before any active generation existed. Other prerequisite failures, such as a missing executable or ordinary virtual-environment error, left a failed first installation without that package block. Manual repair previously cleared a blocked version only when an active generation existed; the dashboard also enabled repair only for `broken`, not `missing`. Correcting Python therefore did not reliably recover the first installation through the supported UI/manual paths.

The installer now marks bootstrap inspection and virtual-environment failures as local prerequisites, with a fixed, redacted explanation. The manifest persists an optional, backward-compatible `prerequisite_failure` separately from package-integrity blocks. Automatic installation pauses while it remains unresolved. Explicit repair of a missing or broken runtime may retry both new prerequisite failures and old first-install manifests, while still verifying the reviewed metadata, wheel, dependency provenance and actual parser before activation. An unsuccessful metadata check restores the original retry guards. When upstream has advanced, an explicit missing-runtime repair may use the already-reviewed version-specific metadata; it cannot silently approve the newer package.

The UI exposes **Repair runtime** for missing/broken states and an explicit confirmation, displays the local prerequisite, and prevents overlapping or disabled integration operations. Healthy incompatible updates remain disabled. Existing installer locking, cancellation, activation, rollback, generation ownership and workflow pins remain enforced.

Seven new inventory regressions exercise the production admission function with injectable external boundaries; the original three tests remain. They cover local prerequisites, explicit versus automatic recovery, legacy manifests without the new field, newer upstream metadata, invalid/unavailable metadata, digest/provenance/parser rejection, lock contention, cancellation and pinned rollback ownership. Three initial recovery regressions failed before the repair. The final inventory target passed **10/10**, and the existing workflow/extraction target passed **9/9**.

These boundary fixtures are not a claim of a completed public-network installation. A separate production apply probe with a supported interpreter reached the official metadata request and returned the sanitized unavailable result in this execution environment. It created no activated generation or permanent candidate block. Required hosted parser/installation acceptance must prove the complete download path.

## Isolated HTTP and native dispatch

Acquisition errors previously arrived as generic I/O errors and fell through to `runtime_invalid`, attributing a rejected or failed destination to the parser. The HTTP boundary now emits `http_policy_denied` for non-public destinations and `http_fetch_failed` for DNS, connection, HTTP status or complete-response UTF-8 failures. Messages are fixed and bounded; they do not include request URLs, credentials, query values or response bodies. Expired deadlines remain `timeout` with `outcome_unknown`, and origin errors retain `origin_denied`.

The shared historical address helper classifies some multicast ranges as global. A separate isolated-HTTP guard now rejects IPv4, IPv6 and IPv4-mapped multicast, preserving the original helper's other consumers. Every resolved address must pass; mixed public/private answers remain denied. DNS pinning, disabled proxies, disabled redirects and response bounds are preserved.

The native `extract` and `support` aliases were parsed but omitted from the common presentation/dispatch group. Actual executables returned the unimplemented-human-output fallback even with `--json`; their stdio MCP consumers inherited the failure. Both aliases now reach their existing handlers, and their human output is emitted once. No parallel handler implementation was added.

Six new acquisition unit cases failed before their repairs. The new `extraction_failure_contract` integration target passed **5/5** after the final support-alias change. It checks both extraction spellings, JSON/human output, stdio and HTTP MCP, direct HTTP, unchanged missing/corrupt-runtime failures, OpenAPI codes, and support parity with the HTTP payload. It is registered in the maintained native inventory, so CI executes it. The documentation records the public failure contract.

A separate actual Scrapling 0.5.2 runtime first parsed a synthetic document successfully, then passed **10 transport probes**: two CLI spellings in two formats, both stdio MCP aliases, direct HTTP, both HTTP MCP aliases and an origin-refusal control. The refused listener received **0 connections**. Runtime health stayed healthy and the manifest was byte-identical before and after, SHA-256 `ea0eec4e84259a05fe8b9539861a13442ab1aff7e6fc7e198889cf57d75abd82`. Its disposable runtime copy was removed afterward.

## Broader verification and CI inventory

The final engine all-target strict Clippy run passed with `native-product,native-browser,test-support`; formatting, whitespace and `xtask ci coverage` passed. The maintained native batch ran its library and every maintained target except the separately provisioned real-browser target: **425 passed and 10 failed initially**. Eight failures were resolved by releasing audit-only temporary build-space pressure; the other two were historical UTC fixture assumptions under inherited Asia/Tehran. The seven affected targets were rerun, then both timezone-sensitive targets passed all four cases under `TZ=UTC`. All **435 initially inventoried cases** therefore have a passing execution; the subsequently added support regression also passed in the final five-case transport target. No original assertion, identity or platform condition was removed.

The timezone observations do not establish a product defect: token timestamps and naive cookie dates intentionally use local time. The frozen expected values require UTC. Windows local-zone portability was not established by a Unix `TZ` override. The independent existing DST tests remain unchanged.

The Rust dashboard passed **102 native tests**, strict Clippy, release WASM library/test compilation and the production dashboard build. Its 71 original native cases remain intact. This patch adds two native views and one WASM confirmation regression; the CI floors are now **12 parity views, 31 supplemental native tests and 154 actual WASM browser tests**. The inventory count was independently checked as 124 existing generated WASM cases plus 30 direct cases. Browser compilation is not browser execution: Chromium/WebView interactions were not run locally because this executor prohibits the Unix sockets they require. Preserve the real-browser CI gate.

The audit also executed all 11 retained source test targets under their UTC fixture environment: **2647 passed, 0 failed, 0 ignored**. The targets cover acceptance (44), browser (235), Cloak consent (9), contracts (520), domain (242), HTTP (348), network (150), ownership (380), performance (16), storage (411) and vault (292). This run used the final extraction/support code and completed successfully in 381.71 seconds. Controlled SDK fixtures are not represented as real installed-browser execution.

## Reproduction commands

Use the repository's pinned Rust toolchain and normal fixture provisioning. The native binary aliases below must point to the actual built engine/runtime, as they do in Native CI. Use PowerShell 7 on Windows and a UTC-configured test host for the historical UTC fixtures. A Unix `TZ` override does not change Windows timezone APIs.

```sh
cargo build --manifest-path engine-rust/Cargo.toml --locked --features native-product,native-browser,test-support --bins
cargo test --manifest-path engine-rust/Cargo.toml --locked --features native-product,native-browser,test-support --lib --test scrapling_runtime_inventory --test workflows_and_scrapling --test extraction_failure_contract
cargo test --manifest-path dashboard/Cargo.toml --locked --all-targets
cargo clippy --manifest-path engine-rust/Cargo.toml --locked --all-targets --features native-product,native-browser,test-support -- -D warnings
cargo run --manifest-path tools/xtask/Cargo.toml --locked -- ci coverage
```

`NUMERA_NATIVE_CANDIDATE` and `NUMERA_NATIVE_ENGINE` identify the built `numera-engine`; `NUMERA_BROWSER_RUNTIME` identifies its runtime sibling. Do not substitute an old released executable for source-under-test evidence.

## Review boundary

The independent audit reviewed the updater, extraction and desktop call paths. This patch does not duplicate PR138's fleet, late-RPC, parser-edge, migration or required real-acceptance changes. Integrate those reviewed changes under the owner's Rules, resolve inventory contexts without dropping either set of tests, and require the final combined source's complete Native CI, real parser/browser, dashboard, security and supported-platform results. Existing release/main successes cannot certify these PR heads. Follow the owner's AGENTS, hooks and exact Spec Kit chain; private rules unavailable in this checkout are not represented as executed.
