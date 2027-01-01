#!/usr/bin/env python3
"""Enforce Orbit workspace crate dependency boundaries (RFC 0006 §4.5).

Reads `cargo metadata --no-deps --format-version 1` and verifies that every workspace
crate only depends on allowed Orbit crates (distinguishing normal vs. dev dependencies).
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from typing import Any

# Allowed normal (`kind is None`) Orbit workspace dependencies per crate.
ALLOWED_NORMAL_ORBIT_DEPS: dict[str, set[str]] = {
    "orbit-core": set(),
    "orbit-protocol": set(),
    "orbit-vt": set(),
    "orbit-actions": {"orbit-core"},
    "orbit-tui": {"orbit-core", "orbit-actions", "orbit-protocol", "orbit-vt"},
    "orbitd": {"orbit-core", "orbit-protocol"},
    "orbit-cli": {
        "orbit-core",
        "orbit-actions",
        "orbit-tui",
        "orbitd",
        "orbit-protocol",
        "orbit-termd",
    },
    "orbit-termd": {"orbit-protocol", "orbit-vt"},
}

# Crates that must also enforce strict isolation even in `[dev-dependencies]`.
STRICT_ALL_KINDS_ORBIT_DEPS: dict[str, set[str]] = {
    "orbit-protocol": set(),
    "orbit-vt": set(),
    "orbit-termd": {"orbit-protocol", "orbit-vt"},
}

# Removed workspace crates / vendored C dependencies that must never reappear
# (RFC 0006 Optional PR A: `orbit-index` and its `rusqlite` dependency were removed).
FORBIDDEN_WORKSPACE_DEPS: set[str] = {"orbit-index", "rusqlite"}

# Explicit allowed `[dev-dependencies]` edges beyond normal deps.
ALLOWED_DEV_ORBIT_DEPS: dict[str, set[str]] = {
    "orbitd": {"orbit-core", "orbit-protocol", "orbit-actions", "orbit-vt"},
}


def check_metadata(metadata: dict[str, Any]) -> list[str]:
    """Return a list of dependency boundary violation messages (empty if valid)."""
    packages = metadata.get("packages", [])
    workspace_members = set(metadata.get("workspace_members", []))
    orbit_crates = {
        pkg["name"]
        for pkg in packages
        if (not workspace_members or pkg.get("id") in workspace_members)
        and pkg["name"].startswith("orbit")
    }

    errors: list[str] = []
    for pkg in packages:
        name = pkg["name"]
        if workspace_members and pkg.get("id") not in workspace_members:
            continue
        for dep in pkg.get("dependencies", []):
            if dep["name"] in FORBIDDEN_WORKSPACE_DEPS:
                errors.append(
                    f"forbidden dependency: {name} -> {dep['name']} "
                    "(SQLite query cache `orbit-index`/`rusqlite` was removed in RFC 0006 Optional PR A)"
                )
        if name not in ALLOWED_NORMAL_ORBIT_DEPS:
            errors.append(
                f"unknown workspace crate '{name}': register its allowed dependency policy in scripts/check_crate_deps.py"
            )
            continue

        allowed_normal = ALLOWED_NORMAL_ORBIT_DEPS[name]
        allowed_dev = ALLOWED_DEV_ORBIT_DEPS.get(name, allowed_normal)
        strict_all = STRICT_ALL_KINDS_ORBIT_DEPS.get(name)

        for dep in pkg.get("dependencies", []):
            dep_name = dep["name"]
            if dep_name not in orbit_crates:
                continue
            kind = dep.get("kind")  # None => normal, "dev" => dev-dependencies, "build" => build-dependencies
            if strict_all is not None and dep_name not in strict_all:
                kind_label = kind or "normal"
                errors.append(
                    f"forbidden {kind_label} dependency: {name} -> {dep_name} "
                    f"(allowed for {name}: {sorted(strict_all) or ['none']})"
                )
            elif kind is None and dep_name not in allowed_normal:
                errors.append(
                    f"forbidden normal dependency: {name} -> {dep_name} "
                    f"(allowed for {name}: {sorted(allowed_normal) or ['none']})"
                )
            elif kind == "dev" and dep_name not in allowed_dev:
                errors.append(
                    f"forbidden dev dependency: {name} -> {dep_name} "
                    f"(allowed dev deps for {name}: {sorted(allowed_dev) or ['none']})"
                )
            elif kind == "build" and dep_name not in allowed_normal:
                errors.append(
                    f"forbidden build dependency: {name} -> {dep_name} "
                    f"(allowed for {name}: {sorted(allowed_normal) or ['none']})"
                )
    return errors


def load_cargo_metadata() -> dict[str, Any]:
    proc = subprocess.run(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"],
        capture_output=True,
        text=True,
        check=True,
    )
    return json.loads(proc.stdout)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Validate Orbit crate dependency rules.")
    parser.add_argument(
        "--metadata-file",
        help="Optional path to a pre-captured `cargo metadata --no-deps --format-version 1` JSON file.",
    )
    args = parser.parse_args(argv)

    if args.metadata_file:
        with open(args.metadata_file, encoding="utf-8") as fh:
            metadata = json.load(fh)
    else:
        metadata = load_cargo_metadata()

    errors = check_metadata(metadata)
    if errors:
        for err in errors:
            print(f"error: {err}", file=sys.stderr)
        return 1

    print("crate dependency check OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
