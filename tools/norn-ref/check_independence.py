"""Check the reference workspace without invoking a build tool."""
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent
ALLOWED = {"serde", "serde_json", "sha2"}


def require(ok, message):
    if not ok:
        sys.exit(f"independence: {message}")


def check_table(table):
    for group in ("dependencies", "dev-dependencies", "build-dependencies"):
        for alias, spec in table.get(group, {}).items():
            options = spec if isinstance(spec, dict) else {}
            name = options.get("package", alias)
            require(name in ALLOWED and not (options.keys() & {"path", "git", "workspace",
                    "registry", "registry-index"}), f"non-independent dependency {alias} ({name})")


def main():
    manifest = tomllib.loads((ROOT / "Cargo.toml").read_text())
    require(manifest["package"]["name"] == "norn-ref", "unexpected root package")
    require("workspace" in manifest and not manifest["workspace"].get("members"),
            "expected one standalone workspace")
    require(not (manifest.keys() & {"patch", "replace"}), "dependency override")
    for table in (manifest, manifest["workspace"], *manifest.get("target", {}).values()):
        check_table(table)
    lock = ROOT / "Cargo.lock"
    if lock.exists():
        packages = tomllib.loads(lock.read_text())["package"]
        for package in packages:
            name = package["name"]
            root = name == "norn-ref" and "source" not in package
            require(root or not name.startswith("norn-"), f"locked package {name}")
            for dep in package.get("dependencies", []):
                require(not dep.split()[0].startswith("norn-"), f"locked edge to {dep}")
    print("independence: standalone workspace, zero shared norn-* dependencies")


if __name__ == "__main__":
    main()
