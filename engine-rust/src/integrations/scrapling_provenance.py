"""Inspect one isolated runtime without importing page data or browser code."""
import datetime
import hashlib
import json
import pathlib
import platform
import re
import sys
import sysconfig
from importlib.metadata import distributions


def log(level, message):
    if level not in {"INFO", "WARNING", "ERROR", "DEBUG"}:
        raise ValueError("Invalid log severity")
    stamp = datetime.datetime.now(datetime.timezone.utc).isoformat()
    print(f"{stamp} {level} {message}", file=sys.stderr)


def python_identity(digest=None):
    return {
        "version": platform.python_version(),
        "implementation": sys.implementation.name,
        "cache_tag": sys.implementation.cache_tag,
        "abi": sysconfig.get_config_var("SOABI") or sys.implementation.cache_tag,
        "interpreter_platform": sysconfig.get_platform(),
        "supported_build": sys.maxsize > 2**32 and not sysconfig.get_config_var("Py_GIL_DISABLED"),
        "system": platform.system(),
        "machine": platform.machine(),
        "executable_sha256": digest or "",
    }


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
    try:
        from scrapling.fetchers import RemoteSession
    except ImportError:
        fetchers_available = False
    else:
        fetchers_available = callable(RemoteSession)
    return {
        "fetchers_available": fetchers_available,
        "python": python_identity(digest),
        "packages": packages,
    }


if __name__ == "__main__":
    try:
        if sys.argv[1:] == ["--bootstrap"]:
            result = python_identity()
        else:
            log("INFO", "Inspecting isolated parser runtime provenance")
            result = inspect()
            log("DEBUG", "Collected interpreter identity and installed distribution versions")
        print(json.dumps(result, separators=(",", ":"), sort_keys=True))
    except Exception as error:
        log("ERROR", f"Runtime inspection failed with {type(error).__name__}")
        raise SystemExit(1)
