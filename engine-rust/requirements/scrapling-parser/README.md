# Optional Scrapling parser runtime

This lock contains the complete parser-only dependency set for the reviewed
Scrapling 0.5.2 integration. It installs no fetcher, browser, shell, or AI extras.
The native browser still owns navigation, identity, cookies, proxy selection,
and process cleanup. A Python virtual environment isolates dependencies; it is
not an operating system security sandbox.

The approved wheel hashes come from these exact official PyPI release records:

| Package | Version | Release metadata |
| --- | --- | --- |
| Scrapling | 0.5.2 | <https://pypi.org/pypi/scrapling/0.5.2/json> |
| cssselect | 1.6.0 | <https://pypi.org/pypi/cssselect/1.6.0/json> |
| frostwork | 0.2.2 | <https://pypi.org/pypi/frostwork/0.2.2/json> |
| lxml | 6.2.1 | <https://pypi.org/pypi/lxml/6.2.1/json> |
| orjson | 3.13.0 | <https://pypi.org/pypi/orjson/3.13.0/json> |
| tld | 0.13.2 | <https://pypi.org/pypi/tld/0.13.2/json> |
| typing-extensions | 4.16.0 | <https://pypi.org/pypi/typing-extensions/4.16.0/json> |
| w3lib | 2.6.0 | <https://pypi.org/pypi/w3lib/2.6.0/json> |

Frostwork is an explicit dependency of w3lib 2.6.0. Its upstream project is
<https://github.com/scrapy/frostwork>; the dependency declaration is in
<https://github.com/scrapy/w3lib/blob/v2.6.0/pyproject.toml>.

## Supported artifacts and installation

The allowlist includes universal Python wheels and available CPython 3.11–3.15
wheels for Windows x64/ARM64 and Linux x64/ARM64, including compatible ABI3
wheels. It excludes source distributions, macOS, 32-bit platforms, PyPy, and
free-threaded interpreter builds. An interpreter/platform combination without
a compatible approved wheel fails installation; it must not trigger a local
source build or dependency upgrade.

The installer downloads and verifies the already approved Scrapling wheel,
then substitutes that exact local wheel into a private copy of this lock.
Pip receives --require-hashes, --no-deps, --only-binary=:all: and an explicit
official PyPI index. This prevents dependency resolution from selecting a
newer transitive package. Pip dependency checks, installed-package reconciliation,
and a real parser/protocol health request must all pass before activation.

Each new generation receives numera-runtime-provenance.json before it can
be activated. The bounded receipt records the exact Python version and
executable SHA-256, pip/bootstrap tool versions, lock and worker SHA-256,
and each parser package's version, wheel name, approved wheel SHA-256, and
official source URL. The wheel digests describe installation inputs; they do
not claim continuous attestation of every installed file or of the host Python
installation. No page HTML, extraction rows, credentials, or proxy data enter
the receipt. Status marks an active generation without a matching receipt as
broken. Apply installs a separate generation without moving any existing venv.
The receipt also records the Python ABI, interpreter source, host architecture,
and whether the installed venv can import `RemoteSession`. The parser-only lock
expects that import to be unavailable.

## Updating the lock

Review versioned official release metadata and upstream dependency changes,
then update every affected exact version and wheel hash together. Never copy
hashes from an unverified installation log. Preserve binary-only installation
and the complete package set; run the real-parser Windows/Linux CI matrix and
the native report validation tests. Missing dependencies, changed versions,
unapproved hashes, and unexpected installed packages must remain refusals.

Updating this lock does not automatically approve a new Scrapling version.
The native installer independently binds its reviewed version, wheel filename,
and SHA-256. Latest upstream metadata can therefore report an incompatible
candidate while the last compatible generation continues serving active jobs.
Activation and rollback retain their existing generation ownership rules.
