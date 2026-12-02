# Desktop readiness verification — 2026-12-02

Baseline: `afea088c7ac0b72f9ed48adb9e1f56f2c48dee3e`, version `0.39.0`.

## Reproduced behavior and correction

The desktop readiness probe previously searched the entire HTTP response for
`"service":"numera-browser"` and searched its status line for ` 200 `. Real
loopback fixtures reproduced four failures before the correction: accepting
`ok: false`, accepting an oversized response containing the marker, rejecting
valid whitespace-formatted JSON, and waiting for connection closure after a
complete sized body.

The invalid-response regression also covers a string-valued `ok`, a service
marker in a header or HTML, malformed/truncated JSON, a `503` status whose reason
contains `200`, and an incomplete `Content-Length` response. The original
substring rules could accept these cases; the corrected probe rejects them.

[The production probe](../../desktop/src-tauri/src/lifecycle.rs) now uses the
desktop's existing blocking Reqwest client to handle HTTP framing. It requires
HTTP `200`, complete JSON, boolean `ok: true`, and the exact Numera service name.
It limits the body to `64 KiB`, applies a `500 ms` connection deadline and a
`2 s` total request deadline, and disables proxies and redirects. The request
still uses the public `/api/ready` endpoint without an API or update token.

The actual caller in [main.rs](../../desktop/src-tauri/src/main.rs) starts
`wait_healthy` inside a fresh `std::thread::spawn`. Client creation, reading, and
drop therefore run on that dedicated thread, outside an entered asynchronous
runtime. This change adds no blocking request to a Tauri async task.

## Executed evidence

Pinned Rust `1.100.1` on Linux. The
[lifecycle harness](../../tools/xtask/lifecycle-tests/src/lib.rs) imports the
production source; its existing stubs cover only Tauri state access and the
update journal. The four new readiness regression tests failed before the fix.
Afterward, **18 tests passed**, comprising **14 existing cases and 4 new cases**,
with no failures or ignored tests. Coverage includes complete sized responses
with an open connection, invalid response bodies/framing, oversized bodies,
redirects, the compact engine payload, and unauthenticated request construction.

Executed successfully against the audit checkout:

```sh
cargo test --manifest-path tools/xtask/lifecycle-tests/Cargo.toml --offline --locked
cargo clippy --manifest-path tools/xtask/lifecycle-tests/Cargo.toml --offline --locked --all-targets -- -D warnings
rustfmt --edition 2021 --check desktop/src-tauri/src/lifecycle.rs desktop/src-tauri/src/lifecycle_tests.rs
git diff --check
```

The separate desktop worktree's two Rust files and lifecycle harness manifest
and lockfile were verified byte-for-byte identical by SHA-256 to those tested
files before this note was written. No additional targets were compiled in the
separate worktree. The harness adds Reqwest's blocking HTTP support and
`serde_json`; the production desktop already depends on both.

## Required platform validation

These results establish Linux lifecycle behavior, not physical GUI or Windows
acceptance. Require fresh Linux and Windows jobs from
[Desktop production contracts](../../.github/workflows/desktop-contracts.yml)
to format, compile, strictly lint, and test the actual Tauri crate. Windows
process ownership, native window startup, and installer/desktop acceptance were
not executed locally and remain subject to their platform gates.
