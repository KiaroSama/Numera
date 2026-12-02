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

## Hosted attach fixture follow-up — issue #136

The initial PR Windows functional job143066841198 failed the unchanged original
foreground attach case after20.98s. The failure artifact proved outer process
settlement but omitted SDK child stderr; its original socket error is therefore
not known. The fixture nevertheless had two concrete defects: Winsock accepted
streams could retain the listener's nonblocking mode, and one TCP read was
incorrectly treated as a complete HTTP header.

The corrected fixture explicitly restores blocking mode, waits for CRLFCRLF
within4096 bytes, and shares one absolute1s deadline across request reads and
response writes. It rejects incomplete-header EOF. Timestamped severity logs
record only safe phase/error categories/native codes. Optional test rendezvous
records only consumed-byte counts. Existing product timeouts, owner semantics
and the original cli_launch_parity source remain unchanged.

A deterministic new case ran against the literal old fixture, with no new
rendezvous support: request line + unfinished header + TCP write EOF. It failed
because the old fixture returned160 HTTP response bytes and a zero exit after
owned settlement. After correction both supplemental cases passed, including
observed delayed/fragmented delivery, full response, acknowledged close, actual
exit, original-owner cleanup, absent claim and closed listener. The unchanged
original foreground case passed too: **3 passing cases, no skips** on pinned
Rust1.100.1/Linux. The new target is registered in native CI. Require fresh
Windows functional execution before claiming that platform's gate is closed.

Sources: [Microsoft accept semantics](https://learn.microsoft.com/en-us/windows/win32/api/winsock2/nf-winsock2-accept),
[pinned Rust Windows socket source](https://github.com/rust-lang/rust/blob/1.100.1/library/std/src/sys/net/connection/socket/windows.rs).
