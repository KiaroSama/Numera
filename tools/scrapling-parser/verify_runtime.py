#!/usr/bin/env python3
"""Verify the locked optional parser and its real worker on one native platform."""

import argparse
import hashlib
import json
import logging
import os
from pathlib import Path
import platform
import re
import signal
import subprocess
import sys
import sysconfig
import tempfile
import threading
import time


OUTPUT_LIMIT = 1024 * 1024
EXPECTED_VERSION = "0.5.2"
EXPECTED_WHEEL = "scrapling-0.5.2-py3-none-any.whl"
EXPECTED_SHA256 = "b5a6b5fb98d8c61e60af69ebc7d420dbffcd7c5ea94f2a81491333f57c6a6bda"
LOG = logging.getLogger("scrapling-parser-ci")


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def canonical(name):
    return re.sub(r"[-_.]+", "-", name).lower()


def read_lock(path):
    packages = {}
    for line in path.read_text(encoding="utf-8").replace("\\\n", "").splitlines():
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        match = re.fullmatch(r"([A-Za-z0-9_.-]+)==([A-Za-z0-9_.-]+)\s+((?:--hash=sha256:[0-9a-f]{64}\s*)+)", line)
        require(match is not None, "The parser lock contains an unsupported requirement")
        name = canonical(match[1])
        require(name not in packages, "The parser lock duplicates a package")
        packages[name] = {"version": match[2], "hashes": re.findall(r"sha256:([0-9a-f]{64})", match[3]), "line": line}
    require(packages.get("scrapling", {}).get("version") == EXPECTED_VERSION,
            "The parser version must be reviewed before changing the runtime gate")
    require("cssselect" in packages, "The reviewed parser lock must include CSS selection")
    return packages


def stop_owned(process):
    if os.name == "nt":
        if process.poll() is None:
            system = Path(os.environ.get("SystemRoot", r"C:\Windows"))
            subprocess.run([str(system / "System32/taskkill.exe"), "/PID", str(process.pid), "/T", "/F"],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=10, check=False)
    else:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    if process.poll() is None:
        process.kill()
    process.wait(timeout=10)


class Runner:
    def __init__(self, directory, report):
        self.directory = directory
        self.report = report
        self.environment = {key: value for key, value in os.environ.items()
                            if key.upper() in {"PATH", "SYSTEMROOT", "WINDIR", "TEMP", "TMP", "TMPDIR", "HOME", "USERPROFILE", "LD_LIBRARY_PATH"}}
        self.environment.update(PIP_CONFIG_FILE=os.devnull, PYTHONUTF8="1", TZ="UTC")

    def run(self, label, command, timeout=90, expected=0, network=False):
        LOG.info("Running %s", label)
        started = time.monotonic()
        options = {"creationflags": subprocess.CREATE_NEW_PROCESS_GROUP} if os.name == "nt" else {"start_new_session": True}
        environment = self.environment.copy()
        if network:
            environment.update({key: value for key, value in os.environ.items()
                                if key.lower() in {"http_proxy", "https_proxy", "all_proxy", "no_proxy"}})
        process = subprocess.Popen([str(part) for part in command], cwd=self.directory,
                                   env=environment, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                   stdin=subprocess.DEVNULL, **options)
        buffers = [bytearray(), bytearray()]
        overflow = threading.Event()

        def read(stream, buffer):
            while block := stream.read(4096):
                if len(buffer) + len(block) > OUTPUT_LIMIT:
                    overflow.set()
                    return
                buffer.extend(block)

        readers = [threading.Thread(target=read, args=(stream, buffer), daemon=True)
                   for stream, buffer in zip((process.stdout, process.stderr), buffers)]
        for reader in readers:
            reader.start()
        refusal = None
        try:
            while process.poll() is None:
                if overflow.is_set() or time.monotonic() - started >= timeout:
                    refusal = "output limit" if overflow.is_set() else "deadline"
                    LOG.warning("Stopping the owned %s process after its %s", label, refusal)
                    stop_owned(process)
                    break
                time.sleep(0.02)
            for reader in readers:
                reader.join(timeout=2)
            if any(reader.is_alive() for reader in readers):
                refusal = "unsettled output pipe"
                stop_owned(process)
            require(refusal is None and not overflow.is_set(), f"{label}: bounded process refusal ({refusal or 'output limit'})")
        finally:
            if process.poll() is None:
                stop_owned(process)
        self.report["commands"].append({
            "label": label, "exit": process.returncode, "seconds": round(time.monotonic() - started, 3),
            "network_transport_environment": network,
            "stdout_bytes": len(buffers[0]), "stderr_bytes": len(buffers[1]),
            "stdout_sha256": hashlib.sha256(buffers[0]).hexdigest(),
            "stderr_sha256": hashlib.sha256(buffers[1]).hexdigest(),
        })
        LOG.debug("%s exited %s; output was captured without logging payloads", label, process.returncode)
        require(expected is None or process.returncode == expected, f"{label}: unexpected exit {process.returncode}")
        return process.returncode, bytes(buffers[0]), bytes(buffers[1])


def python_in(directory):
    return directory / ("Scripts/python.exe" if os.name == "nt" else "bin/python")


def pip_command(python, *arguments):
    return [python, "-I", "-B", "-m", "pip", "--isolated", "--disable-pip-version-check",
            "--no-input", "--no-cache-dir", *arguments]


def inspect(runner, python, source, label):
    _, output, _ = runner.run(label, [python, "-I", "-B", source], timeout=20)
    return json.loads(output)


def verify(args, report):
    root = Path(__file__).resolve().parents[2]
    requirements = root / "engine-rust/requirements/scrapling-parser/requirements.txt"
    worker = root / "engine-rust/src/integrations/scrapling_worker.py"
    inspector = root / "engine-rust/src/integrations/scrapling_provenance.py"
    packages = read_lock(requirements)
    actual_arch = {"amd64": "x64", "x86_64": "x64", "aarch64": "arm64", "arm64": "arm64"}.get(platform.machine().lower())
    interpreter_platform = sysconfig.get_platform().lower()
    interpreter_arch = next((arch for suffix, arch in (("amd64", "x64"), ("x86_64", "x64"), ("aarch64", "arm64"), ("arm64", "arm64"))
                             if interpreter_platform.endswith(suffix)), None)
    actual_system = platform.system().lower()
    require(actual_system in {"windows", "linux"}, "This gate covers the supported Windows and Linux platforms")
    require(actual_arch is not None and interpreter_arch == actual_arch and sys.maxsize > 2**32,
            "This gate requires a native 64-bit interpreter matching its host architecture")
    require(args.architecture is None or actual_arch == args.architecture, "The selected interpreter architecture does not match this CI leg")
    require(args.system is None or actual_system == args.system, "The selected interpreter OS does not match this CI leg")
    report.update(platform={"system": actual_system, "architecture": actual_arch, "interpreter_platform": interpreter_platform},
                  source_hashes={str(path.relative_to(root)): digest(path) for path in (requirements, worker, inspector, Path(__file__).resolve())})
    args.work_directory.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="parser-contract-", dir=args.work_directory) as work:
        directory = Path(work)
        runner = Runner(directory, report)
        environments = {name: directory / name for name in ("verified", "wrong-hash", "missing-dependency")}
        for name, target in environments.items():
            runner.run(f"create-{name}-environment", [sys.executable, "-I", "-B", "-m", "venv", target], timeout=90)
        python = python_in(environments["verified"])
        wheelhouse = directory / "wheels"
        wheelhouse.mkdir()
        runner.run("download-locked-binary-wheels", pip_command(python, "download", "--require-hashes",
                   "--only-binary=:all:", "--no-deps", "--index-url", "https://pypi.org/simple",
                   "--timeout", "20", "--retries", "1", "--dest", wheelhouse, "--requirement", requirements), timeout=240, network=True)
        wheels = []
        for path in sorted(wheelhouse.iterdir()):
            require(path.suffix == ".whl" and path.is_file() and not path.is_symlink(), "The parser download produced a non-wheel artifact")
            require(path.stat().st_size <= 128 * 1024 * 1024, "A parser wheel exceeds its explicit size limit")
            parts = path.name.split("-")
            name, version, checksum = canonical(parts[0]), parts[1], digest(path)
            require(name in packages and version == packages[name]["version"] and checksum in packages[name]["hashes"],
                    "A downloaded wheel is outside the reviewed lock")
            if name == "scrapling":
                require(path.name == EXPECTED_WHEEL and checksum == EXPECTED_SHA256,
                        "Scrapling does not match the reviewed wheel")
            wheels.append({"name": name, "version": version, "filename": path.name, "sha256": checksum, "size": path.stat().st_size})
        require(len(wheels) == len(packages) and {item["name"] for item in wheels} == set(packages),
                "The wheelhouse must contain exactly one artifact per locked dependency")
        report["wheels"] = wheels
        install_flags = ["install", "--require-hashes", "--only-binary=:all:", "--no-deps",
                         "--no-index", "--find-links", wheelhouse]
        pip_report = args.output.parent / "pip-install-report.json"
        runner.run("install-verified-offline-runtime", pip_command(python, *install_flags, "--report", pip_report,
                   "--requirement", requirements), timeout=120)
        require(pip_report.stat().st_size <= OUTPUT_LIMIT, "The pip report exceeds its evidence bound")
        report["pip_report"] = {"path": pip_report.name, "sha256": digest(pip_report)}
        runner.run("check-complete-dependency-closure", pip_command(python, "check"), timeout=30)
        provenance = inspect(runner, python, inspector, "inspect-verified-runtime")
        installed = {key: value for key, value in provenance["packages"].items() if key not in {"pip", "setuptools"}}
        require(installed == {name: item["version"] for name, item in packages.items()}, "Installed runtime versions differ from the complete reviewed lock")
        require(provenance["fetchers_available"] is False, "The parser-only lock must not include fetchers")
        report["runtime"] = provenance

        wrong = directory / "wrong-hash.txt"
        wrong.write_text(f"cssselect=={packages['cssselect']['version']} --hash=sha256:{'0' * 64}\n", encoding="utf-8")
        bad_python = python_in(environments["wrong-hash"])
        code, out, err = runner.run("reject-wrong-wheel-hash", pip_command(bad_python, *install_flags, "--requirement", wrong), expected=None)
        require(code != 0 and b"DO NOT MATCH THE HASHES" in out + err, "A deliberately wrong wheel hash was not refused by the hash gate")
        require("cssselect" not in inspect(runner, bad_python, inspector, "inspect-rejected-install")["packages"],
                "The rejected hash check still installed the package")
        missing = directory / "missing-dependency.txt"
        missing.write_text("\n".join(item["line"] for name, item in packages.items() if name != "cssselect") + "\n", encoding="utf-8")
        missing_python = python_in(environments["missing-dependency"])
        runner.run("install-incomplete-negative-control", pip_command(missing_python, *install_flags, "--requirement", missing), timeout=120)
        code, out, _ = runner.run("reject-missing-parser-dependency", pip_command(missing_python, "check"), timeout=30, expected=None)
        require(code != 0 and b"requires cssselect, which is not installed" in out.lower(),
                "pip check did not identify the deliberately missing CSS dependency")
        report["negative_controls"] = {"wrong_hash_refused_without_install": True, "missing_dependency_refused": True}

        cases = [
            ("selected-text", "<main><p>Alpha</p><p>Beta</p></main>", ["p::text"], 1024, False, "succeeded", [["Alpha", "Beta"]], False),
            ("unicode-byte-bound", "<p>" + "é🍇" * 10 + "</p>", ["p::text"], 5, False, "succeeded", [["é"]], True),
            ("invalid-selector", "<p>Alpha</p>", ["["], 1024, False, "invalid_selector", [], False),
            ("snapshot-truncation", "<p>Alpha</p>", ["p::text"], 1024, True, "succeeded", [["Alpha"]], True),
            ("xpath-scalars", "<main><p>Alpha</p><p>Beta</p></main>", ["string(//p[1])", "count(//p)", "boolean(//p)"], 1024, False, "succeeded", [["Alpha"], ["2.0"], ["true"]], False),
            ("base-href-links", '<base href="/folder/"><a href="child">web</a><a href="file:///secret">file</a>', ["a::text"], 1024, False, "succeeded", [["web", "file"]], False),
            ("adaptive-css", "<p>Alpha</p>", ["p::text"], 1024, False, "succeeded", [["Alpha"]], False),
            ("match-count-bound", "<p>Alpha</p>" * 201, ["p::text"], 32768, False, "succeeded", [["Alpha"] * 200], True),
            ("malformed-link-between-valid", '<p>Alpha</p><a href="/first">one</a><a href="http://[bad">broken</a><a href="/last">two</a>', ["p::text"], 1024, False, "succeeded", [["Alpha"]], False),
            ("malformed-base", '<base href="http://[bad"><p>Alpha</p><a href="/good">one</a>', ["p::text"], 1024, False, "succeeded", [["Alpha"]], False),
            ("invalid-port-link", '<p>Alpha</p><a href="https://example.test:bad/path">bad</a><a href="/good">one</a>', ["p::text"], 1024, False, "succeeded", [["Alpha"]], False),
            ("whitespace-scalars", "   ", ["count(//p)", "boolean(//p)", "string(//p)"], 1024, False, "succeeded", [["0.0"], ["false"], [""]], False),
            ("comment-scalars", "<!-- no elements -->", ["count(//p)", "boolean(//p)", "string(//p)"], 1024, False, "succeeded", [["0.0"], ["false"], [""]], False),
            ("doctype-scalars", "<!DOCTYPE html>", ["count(//p)", "boolean(//p)", "string(//p)"], 1024, False, "succeeded", [["0.0"], ["false"], [""]], False),
            ("false-empty-scalars", "<main><p></p></main>", ["boolean(//missing)", "string(//p)", "count(//missing)"], 1024, False, "succeeded", [["false"], [""], ["0.0"]], False),
            ("link-count-bound", "<p>Alpha</p>" + "".join(f'<a href="/{index}">x</a>' for index in range(129)), ["p::text"], 32768, False, "succeeded", [["Alpha"]], True),
            ("fragment-scalar-context", '<main id="readable"><p>A</p></main>', ["xpath=name(.)", "string(./@id)", "count(./p)"], 1024, False, "succeeded", [["main"], ["readable"], ["1.0"]], False),
            ("comment-scalar-preservation", "<html><body><!-- retained comment --><p>A</p></body></html>", ["count(//comment())", "boolean(//comment())"], 1024, False, "succeeded", [["1.0"], ["true"]], False),
            ("hostless-base", '<base href="https://:443/folder/"><p>Alpha</p><a href="child">one</a>', ["p::text"], 1024, False, "succeeded", [["Alpha"]], False),
            ("credential-links", '<p>Alpha</p><a href="https://name:secret@example.test/private">credentials</a><a href="https://@example.test/empty">empty userinfo</a><a href="/good">one</a>', ["p::text"], 1024, False, "succeeded", [["Alpha"]], False),
        ]
        expected_links = {
            "base-href-links": ["https://example.test/folder/child"],
            "malformed-link-between-valid": ["https://example.test/first", "https://example.test/last"],
            "malformed-base": ["https://example.test/good"],
            "invalid-port-link": ["https://example.test/good"],
            "link-count-bound": [f"https://example.test/{index}" for index in range(128)],
            "hostless-base": ["https://example.test/original/child"],
            "credential-links": ["https://example.test/good"],
        }
        report["worker_cases"] = []
        for name, html, selectors, maximum, prior_truncation, status, rows, truncated in cases:
            job_id = f"parser-ci-{name}"
            request = {"schema_version": 1, "job_id": job_id, "html_snapshot": html,
                       "selectors": selectors, "max_bytes": maximum, "truncated": prior_truncation}
            if name in expected_links:
                request.update(base_url="https://example.test/original/", extract_links=True)
            if name == "adaptive-css":
                request.update(adaptive=True, base_url="https://example.test/")
            path = directory / "request.json"
            path.write_text(json.dumps(request, ensure_ascii=True), encoding="utf-8")
            try:
                _, output, _ = runner.run(f"worker-{name}", [python, "-I", "-B", worker, path], timeout=20)
            finally:
                path.unlink(missing_ok=True)
            result = json.loads(output)
            require(result["schema_version"] == 1 and result["job_id"] == job_id
                    and result["runtime_version"] == EXPECTED_VERSION, f"{name}: worker correlation/version mismatch")
            require(result["status"] == status and result["rows"] == rows and result["truncated"] is truncated,
                    f"{name}: worker did not meet its bounded extraction contract")
            require(result["links"] == expected_links.get(name, []),
                    f"{name}: unexpected links")
            total = (sum(len(item.encode("utf-8")) for row in result["rows"] for item in row)
                     + sum(len(link.encode("utf-8")) for link in result["links"]))
            require(total <= maximum and all(len(row) <= 200 for row in result["rows"]), f"{name}: worker exceeded its output limits")
            require(result["warnings"] == (["Invalid CSS or XPath selector"] if status == "invalid_selector" else []),
                    f"{name}: unexpected worker warning")
            report["worker_cases"].append({"name": name, "passed": True, "status": status,
                "selected_bytes": total, "truncated": truncated, "correlation_verified": True})
        LOG.info("All parser cases and both dependency negative controls passed")
        LOG.warning("This parser-only gate does not exercise browser control or Python-free product installation")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work-directory", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--architecture", choices=("x64", "arm64"))
    parser.add_argument("--system", choices=("windows", "linux"))
    parser.add_argument("--debug", action="store_true")
    args = parser.parse_args()
    args.work_directory = args.work_directory.resolve()
    args.output = args.output.resolve()
    args.output.parent.mkdir(parents=True, exist_ok=True)
    logging.Formatter.converter = time.gmtime
    logging.basicConfig(level=logging.DEBUG if args.debug else logging.INFO,
                        format="%(asctime)s UTC %(levelname)s %(message)s",
                        handlers=[logging.StreamHandler(), logging.FileHandler(args.output.with_suffix(".log"), encoding="utf-8")])
    report = {"schema_version": 1, "passed": False, "commands": [],
              "evidence_class": "actual optional parser and pip; synthetic pages; no browser session"}
    result = 1
    try:
        verify(args, report)
        report["passed"] = True
        result = 0
    except Exception as error:
        LOG.error("Parser verification failed: %s", str(error) if isinstance(error, RuntimeError) else type(error).__name__)
        report["error_type"] = type(error).__name__
    finally:
        args.output.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return result


if __name__ == "__main__":
    raise SystemExit(main())
