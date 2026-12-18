"""The rex-probe a script runs: one built from this checkout now, never a stale leftover.

Shared by connection-only-smoke.py and keymap-fixture.py. An explicit path (an argument or
REX_PROBE, as the Nix check passes its own release build) is used as given. Otherwise Cargo
builds the protocol-only probe first, which does nothing when it is already current, and the
script runs the binary Cargo reports, wherever the target directory is. Either way the probe
must answer --version with this checkout's package version and, when both are known, the
commit HEAD is on (build.rs embeds `git rev-parse --short=7 HEAD`, or `unknown` outside a git
checkout, as in the Nix build). A probe from another version or commit is refused, and the
version it reports is printed so a run records which probe it used.
"""

import json
import os
import re
import subprocess
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def build():
    """Build rex-probe from this checkout and return the executable Cargo produced."""
    result = subprocess.run(
        ["cargo", "build", "--locked", "--no-default-features", "--bin", "rex-probe",
         "--message-format=json-render-diagnostics"],
        cwd=ROOT, stdout=subprocess.PIPE, text=True, check=True)
    for line in result.stdout.splitlines():
        message = json.loads(line)
        if (message.get("reason") == "compiler-artifact"
                and message.get("target", {}).get("name") == "rex-probe"
                and message.get("executable")):
            return Path(message["executable"])
    raise SystemExit("cargo built no rex-probe executable")


def expected_version():
    """`[package].version` from this checkout's Cargo.toml."""
    with open(ROOT / "Cargo.toml", "rb") as manifest:
        return tomllib.load(manifest)["package"]["version"]


def expected_commit():
    """The short commit build.rs would embed for this checkout, or None outside a git checkout."""
    def git(*args):
        result = subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True)
        return result.stdout.strip() if result.returncode == 0 else None
    try:
        top = git("rev-parse", "--show-toplevel")
        if top is None or Path(top).resolve() != ROOT:
            return None
        return git("rev-parse", "--short=7", "HEAD")
    except FileNotFoundError:
        return None


def check(probe, reported):
    """Refuse `reported` (the probe's --version line) unless it is this checkout's build."""
    found = re.fullmatch(r"rex-probe (\S+) \((\S+)\)", reported)
    if found is None:
        raise SystemExit(f"{probe} does not answer --version; it predates this checkout, so rebuild it")
    version, commit = found.groups()
    if version != expected_version():
        raise SystemExit(f"{probe} is rex-probe {version}, not this checkout's {expected_version()}; rebuild it")
    head = expected_commit()
    if commit != "unknown" and head is not None and commit != head:
        raise SystemExit(f"{probe} was built at {commit}, not this checkout's {head}; rebuild it")


def resolve(explicit=None):
    """The probe to run: `explicit`, else $REX_PROBE, else a fresh build. Checked with --version."""
    given = explicit or os.environ.get("REX_PROBE")
    probe = Path(given).resolve() if given else build()
    if not probe.is_file():
        raise SystemExit(f"rex-probe not found: {probe}")
    try:
        result = subprocess.run([str(probe), "--version"], capture_output=True, text=True,
                                timeout=15)
    except subprocess.TimeoutExpired:
        result = None
    reported = result.stdout.strip() if result is not None and result.returncode == 0 else ""
    check(probe, reported)
    print(f"Using {reported} at {probe}")
    return probe
