"""Inspect one isolated runtime without importing page data or browser code."""
import datetime
import hashlib
import json
import pathlib
import platform
import re
import sys
from importlib.metadata import distributions


def log(level, message):
    if level not in {"INFO", "WARNING", "ERROR", "DEBUG"}:
        raise ValueError("Invalid log severity")
    stamp = datetime.datetime.now(datetime.timezone.utc).isoformat()
    print(f"{stamp} {level} {message}", file=sys.stderr)


def inspect():
    packages = {}
    for distribution in distributions():
        name = re.sub(r"[-_.]+", "-", distribution.metadata["Name"]).lower()
        if name in packages:
            raise ValueError("Duplicate installed distribution")
        packages[name] = distribution.version
    executable = pathlib.Path(sys.executable)
    if executable.stat().st_size > 64 * 1024 * 1024:
        raise ValueError("Interpreter exceeds its provenance limit")
    with executable.open("rb") as source:
        digest = hashlib.file_digest(source, "sha256").hexdigest()
    return {
        "python": {
            "version": platform.python_version(),
            "implementation": sys.implementation.name,
            "cache_tag": sys.implementation.cache_tag,
            "system": platform.system(),
            "machine": platform.machine(),
            "executable_sha256": digest,
        },
        "packages": packages,
    }


if __name__ == "__main__":
    try:
        log("INFO", "Inspecting isolated parser runtime provenance")
        result = inspect()
        log("DEBUG", "Collected interpreter identity and installed distribution versions")
        print(json.dumps(result, separators=(",", ":"), sort_keys=True))
    except Exception as error:
        log("ERROR", f"Runtime inspection failed with {type(error).__name__}")
        raise SystemExit(1)
