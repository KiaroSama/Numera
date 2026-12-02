# HTTPS relay and Camoufox replay correction

Owner review must follow the repository Rules, hooks and prescribed Spec Kit
chain. The public audit checkout did not contain the owner's private chain;
execution of those unavailable stages is not claimed.

This correction addresses issue #132 after the diagnostics/schedule correction
in PR #131. Baseline: v0.38.1, commit
`e720077ee0db2d8aa0a9a00965f61b424a3cd637`.

## Confirmed problems

- Native HTTPS transport already verified certificates and hostnames, but
  launch-option composition discarded its relay for an unauthenticated HTTPS
  proxy. The selected relay now takes precedence across option families;
  credential-without-relay refusal remains.
- Camoufox capability output omitted most stored fingerprint fields. Every one
  of the 38 known serialized fields now has a disposition and reason. Generated
  values are partial and unforwarded Manager controls are unsupported. This
  metadata does not pretend to observe page values.
- Persisted identity replay accepted an unsupported generator or changed
  engine/resource generation. Replay is now bound to a supported generator,
  Firefox build/property inputs, pinned model/catalog data, font configuration
  and host OS/architecture. Incompatible records remain readable and unchanged;
  launch returns sanitized migration guidance before creating the browser.
  Regeneration remains explicit and replaces the old record only on success.

## Reproduction and verification

The new HTTPS composition test failed before repair; afterward all four tests
in `https_proxy_tls` passed, retaining trusted/untrusted TLS, credential
non-disclosure and no-direct-fallback controls. Two incompatible-identity
worker tests failed before repair and passed afterward. The complete
`backend_options_and_identity` target passed 14 cases after the all-field
capability regression first failed on missing `platform` disposition.

An additional real Manager/native-runtime test used unmodified pinned
Playwright 1.65.1 and Patchright 1.64.3 SDKs, each with and without synthetic
HTTPS credentials. Their selected executable was an inert argument recorder:
four corrected cases selected the native relay, omitted `--no-sandbox` and
left no session claims. This is final-argument/cleanup evidence, not a real
renderer or TLS-on-wire observation.

The existing selected live-SDK test identity is extended with:

1. A loopback private-CA TLS proxy for Playwright/Patchright. Actual browser
   navigation must render an exact fixture marker; server evidence requires a
   completed TLS connection and the exact authorized request, including the
   authenticated/unauthenticated distinction. The native relay alone receives
   the private root. No host trust-store or browser TLS bypass is installed.
2. Actual authorized page HTML, hidden content/attributes, selector-specific
   text, UTF-8 byte bounds and wrong-origin refusal, followed by continued
   browser usability.
3. A Camoufox fresh-worker relaunch subset comparing the saved identity bytes
   and observed user agent, platform, cores and languages after the first owner
   settles. This is not a full frames/workers/two-profile/Manager-restart claim.

The shared TLS certificate/key literals are public loopback-only fixtures,
mechanically unchanged from the existing HTTPS tests. Server tasks, clients,
headers and deadlines are bounded, with owned cleanup on every exit.

The new real-browser assertions require execution in the existing hosted SDK
lanes before readiness. Local Chrome could not initialize because the executor
refused its AF_UNIX singleton socket; no local renderer pass is claimed. No
Windows renderer-token/Linux sandbox-state measurement or licensed Cloak run
is implied by argument captures or process-ownership tests.

## Historical and product boundaries

The historical selected source and green probe are unchanged. The reviewed
current Adapter caller hash and its mechanically adapted hash are refreshed
for the added typed identity-error branch. The current options-file pin is
also refreshed for the reviewed relay-selection change; its registered-driver
wrapper and launch caller are byte-identical to the previous versions. The
existing historical options source still supplies the complete original build
implementation. Strict controls require the exact launch substitution and
refuse unknown options, wrapper, launch or selected-caller-overlap changes.
The original source tests and negative-control assertions remain. The repaired
current-caller test passed locally; the complete local source-CI run plus its
targeted follow-up passed 642 distinct cases, with one unchanged AF_UNIX
fixture blocked by the executor. Hosted execution remains required.

The companion integration PR completes migration-reason and unsupported-field
presentation in the dashboard. Review the complete stack, not an isolated UI
claim. macOS remains intentionally unsupported. NCB-2 types are a future
contract scaffold; the current Manager has no executable Core transport and
truthfully reports missing. This change does not replace that future project.

## Reviewer acceptance

Run the current locked native gates, four TLS controls, 14 capability/identity
cases, both replay cases, historical caller controls and selected real SDK
lanes at the actual PR head. Preserve old identity bytes on failure, explicit
regeneration, supported desktop/mobile admission boundaries and no silent
network/sandbox fallback. The audit author opens this PR and does not merge or
close it; final integration follows the owner's Rules.
