import copy
import importlib.util
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT_PATH = ROOT / "scripts" / "check_crate_deps.py"
SPEC = importlib.util.spec_from_file_location("check_crate_deps", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
CHECK_CRATE_DEPS = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(CHECK_CRATE_DEPS)


def _synthetic_metadata() -> dict:
    return {
        "workspace_members": [
            "orbit-core",
            "orbit-protocol",
            "orbit-actions",
            "orbit-tui",
            "orbitd",
            "orbit-cli",
            "orbit-termd",
        ],
        "packages": [
            {"id": "orbit-core", "name": "orbit-core", "dependencies": []},
            {"id": "orbit-protocol", "name": "orbit-protocol", "dependencies": []},
            {
                "id": "orbit-actions",
                "name": "orbit-actions",
                "dependencies": [{"name": "orbit-core", "kind": None}],
            },
            {
                "id": "orbit-tui",
                "name": "orbit-tui",
                "dependencies": [
                    {"name": "orbit-core", "kind": None},
                    {"name": "orbit-actions", "kind": None},
                ],
            },
            {
                "id": "orbitd",
                "name": "orbitd",
                "dependencies": [
                    {"name": "orbit-core", "kind": None},
                    {"name": "orbit-actions", "kind": "dev"},
                    {"name": "orbit-protocol", "kind": "dev"},
                ],
            },
            {
                "id": "orbit-cli",
                "name": "orbit-cli",
                "dependencies": [
                    {"name": "orbit-core", "kind": None},
                    {"name": "orbit-actions", "kind": None},
                    {"name": "orbit-tui", "kind": None},
                    {"name": "orbitd", "kind": None},
                ],
            },
            {
                "id": "orbit-termd",
                "name": "orbit-termd",
                "dependencies": [{"name": "orbit-protocol", "kind": None}],
            },
        ],
    }


class CrateDependencyGuardTest(unittest.TestCase):
    def test_real_workspace_passes_dependency_rules(self) -> None:
        metadata = CHECK_CRATE_DEPS.load_cargo_metadata()
        errors = CHECK_CRATE_DEPS.check_metadata(metadata)
        self.assertEqual(errors, [], f"unexpected workspace dependency violations: {errors}")

        # Explicitly verify orbit-protocol has zero Orbit dependencies.
        proto = next(p for p in metadata["packages"] if p["name"] == "orbit-protocol")
        orbit_deps = [d["name"] for d in proto["dependencies"] if d["name"].startswith("orbit")]
        self.assertEqual(orbit_deps, [])

    def test_rejects_forbidden_edges(self) -> None:
        base = _synthetic_metadata()
        self.assertEqual(CHECK_CRATE_DEPS.check_metadata(base), [])

        cases = [
            ("orbit-protocol", {"name": "orbit-core", "kind": None}),
            ("orbit-protocol", {"name": "orbit-core", "kind": "dev"}),
            ("orbit-tui", {"name": "orbitd", "kind": None}),
            ("orbit-core", {"name": "orbit-actions", "kind": None}),
            ("orbit-actions", {"name": "orbitd", "kind": None}),
            ("orbitd", {"name": "orbit-actions", "kind": None}),
            ("orbit-termd", {"name": "orbit-core", "kind": None}),
            ("orbit-termd", {"name": "orbitd", "kind": "dev"}),
        ]
        for crate_name, bad_dep in cases:
            with self.subTest(crate=crate_name, dep=bad_dep):
                mutated = copy.deepcopy(base)
                pkg = next(p for p in mutated["packages"] if p["name"] == crate_name)
                pkg["dependencies"].append(bad_dep)
                errors = CHECK_CRATE_DEPS.check_metadata(mutated)
                self.assertTrue(
                    errors,
                    f"expected forbidden dependency {crate_name} -> {bad_dep} to fail",
                )

    def test_rejects_removed_sqlite_dependencies(self) -> None:
        base = _synthetic_metadata()
        self.assertEqual(CHECK_CRATE_DEPS.check_metadata(base), [])
        for forbidden in ("rusqlite", "orbit-index"):
            for kind in (None, "dev", "build"):
                with self.subTest(dep=forbidden, kind=kind):
                    mutated = copy.deepcopy(base)
                    pkg = next(
                        p for p in mutated["packages"] if p["name"] == "orbit-cli"
                    )
                    pkg["dependencies"].append({"name": forbidden, "kind": kind})
                    errors = CHECK_CRATE_DEPS.check_metadata(mutated)
                    self.assertTrue(
                        errors,
                        f"expected forbidden dependency orbit-cli -> {forbidden} ({kind}) to fail",
                    )


if __name__ == "__main__":
    unittest.main()
