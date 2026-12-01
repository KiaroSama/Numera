# Detached diagnostics and schedule corruption — 2026-12-02

Tracks #130; baseline `e720077ee0db2d8aa0a9a00965f61b424a3cd637`, released0.38.1.

## Reproduction and correction

Real released CLI/supervisor tests reproduced proxy-user leakage from stored records and Netscape cookie values in detached job logs and human/JSON views. The correction shares argument projection between new handoffs and historical metadata, redacts structured credential keys and nested JSON, and suppresses Netscape documents/headerless rows. Selected extraction rows/artifacts also remain outside diagnostics. Foreground responses and deliberately selected export files are unaffected.

Corrupt schedule operations already preserved bytes. The HTTP layer now preserves the typed corruption category, returns JSON `schedule_store_corrupted`, and explains backing up and repairing/restoring the unchanged file. Unrelated filesystem errors retain their original generic classification. The error type resides outside the historically substituted storage implementation so checkpoint builds remain valid.

## Executed checks

Pinned Rust1.100.1 on Linux. `cargo test --manifest-path engine-rust/Cargo.toml --locked --features test-support --test job_credentials --test job_diagnostics_redaction --test schedule_corruption --test schedule_routes_parity -- --test-threads=2` exercised **17 passing cases** (7+6+3+1) in a combined working-tree run. The cookie transport peer is a compiled deterministic fixture; this is actual process/CLI/MCP/storage evidence, not live-browser compatibility evidence. CI on this PR independently verifies its committed tree and supported platforms.

Controls cover vault off/on, new and historical diagnostics, human/JSON/MCP views, explicit file export, exact malformed-byte preservation, and unrelated I/O. All credentials are synthetic. No live user data was read.

## Review contract

Follow owner Rules, hooks and the exact Spec Kit chain. Re-run existing sealing, ownership, historical-source and native CI gates. Check author and committer email are both `Kiaro.Sama.Dev@gmail.com`. The publishing auditor may open/update this PR only; the owner's reviewer performs merge or justified closure under those Rules.
