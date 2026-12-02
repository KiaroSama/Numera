# Extraction delivery and optional parser runtime correction

Owner review must follow the repository Rules, hooks and prescribed Spec Kit chain. Private checks are not represented as executed by this audit.

## Why this change is needed

Refs [#133](https://github.com/KiaroSama/Numera-Browser/issues/133). This is the integration follow-up stacked after [#131](https://github.com/KiaroSama/Numera-Browser/pull/131) and [#134](https://github.com/KiaroSama/Numera-Browser/pull/134), which addresses [#132](https://github.com/KiaroSama/Numera-Browser/issues/132).

The released Manager can save extraction workflows but cannot delete them through CLI, HTTP or MCP. Successful extraction workflows discard their selected rows, and direct extraction has no independently usable cancellation control. The dashboard also offers installation for incompatible Scrapling metadata and cannot show progress while Apply is pending. The optional parser installer needs a complete dependency lock and recorded runtime inputs, rather than a pin for Scrapling alone.

## Changes and resulting behavior

- **Shared workflow deletion:** select the QA or extraction definition store under the existing definitions lock, preserve run history and the other workflow mode, and refuse ambiguous duplicate IDs. Update CLI help to describe both supported kinds.
- **Selected extraction results:** return bounded selected rows as structured run artifacts. Persist them only with explicit `retain_results: true`; background extraction requires that choice. The complete artifact array is limited to 64 KiB, with truthful truncation, profile/step references and no retained raw-page HTML. The dashboard presents escaped results, per-profile/step outcomes and bounded JSON export, with a default-off retention choice.
- **Direct extraction cancellation:** register a job-scoped control, expose the authenticated cancel endpoint and keep Cancel available while Extract is pending. HTTP 202 acknowledges the request; only the original extraction result establishes settlement. Cancellation does not stop the selected or unrelated browser session.
- **Truthful integration state:** disable Update now for incompatible metadata while retaining the reported version and reason; refresh visible module progress during a pending install. A disabled Scrapling Apply exits unsuccessfully while diagnostic status remains readable. Show actionable Camoufox migration reasons and label stored settings that the Manager does not apply.
- **Locked optional runtime:** require all eight reviewed parser packages and approved wheel hashes, binary-only installation, dependency reconciliation, `pip check` and real parser health before activation. Record the interpreter identity, package versions, wheel inputs and source/lock hashes per generation. Existing generations without receipts remain usable and explicitly unrecorded.
- **Independent dependency verification:** add real parser gates on native Windows and Linux x64/ARM64, including wrong-hash and missing-dependency negative controls. Add weekly pip Dependabot coverage and its strict configuration regression. Existing historical test identities remain intact.

## Verification recorded so far

| Evidence | Observed result and boundary |
| --- | --- |
| Released CLI/API/MCP deletion reproduction → rebuilt executable | The release failed to delete extraction definitions on all three surfaces while the QA control worked. The repaired executable passed all 9 fixture checks and shut down cleanly. |
| Dashboard native regressions | The incompatible-install/detail/artifact cases failed before correction. Cancellation also failed before wiring. The final renderer suite passed all 8 cases; all 98 native dashboard cases passed, with strict native and WASM lint also green. |
| Browser-target preparation | The executable compiled and listed 151 unique WASM cases. Local Chrome was blocked before any case ran by the executor's AF_UNIX socket restriction. This is not a browser test pass. |
| Selected-result lifecycle | The controlled RPC peer fixture passed an actual Manager shutdown/restart: the saved revision-2 definition and retained completed run/rows survived exactly; retention-off history contained no rows; no work was resubmitted. This verifies Manager persistence and routing, not a live browser capture. |
| Real optional parser | Native Linux x64 CPython 3.12 passed the complete eight-package install, dependency check, both negative controls and all five real worker cases. An audit-only transport override was used for the official download; product environment policy is unchanged. This is parser/pip evidence, separate from Rust activation and hosted platform execution. |

## Final source and remaining hosted gates

- Full local engine execution recorded 3052 passes and 2 documentation failures. After the additive cancellation route catalog and stable schema rebuild, the final affected run passed all 111 cases with 1 selected live-SDK case explicitly ignored for hosted execution. The new live helper compiled; all 9 parser/provenance cases and all 3 CLI outcome cases passed. Strict engine lint and normal exact-head platform workflows must remain green.
- Dashboard: final 71 historical + 27 supplemental native cases (including 8 renderer cases) and strict native/WASM lint passed. **151 actual Chromium WASM cases** remain the hosted execution gate, including held-request progress, explicit retention/export and cancellation settlement.
- `dependency_update_regressions`: all **3** ordinary cases passed locally and remain in the existing bounded, unfiltered hosted step.
- All **4** jobs in **Optional Scrapling parser verification**. This is an independent workflow; a green Native CI aggregate does not replace it.

Exact-head hosted outcomes and final source identity will be recorded before readiness. Compilation/listing is never counted as actual browser execution. No local Windows/WebView activation, greenfield Core implementation, macOS delivery or broad browser-performance improvement is claimed.

This PR requests owner review. Merge, issue/PR closure and release publication remain owner decisions; no such action is requested or performed by the assistant.
