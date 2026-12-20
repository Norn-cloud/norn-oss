import contextlib
import hashlib
import importlib.util
import io
import json
import os
import re
import stat
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO_ROOT = Path(__file__).resolve().parents[2]
INSTALLER_PATH = Path(__file__).resolve().parent / "install-exact.py"
SPEC = importlib.util.spec_from_file_location("install_exact", INSTALLER_PATH)
assert SPEC is not None and SPEC.loader is not None
INSTALLER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(INSTALLER)

TRIPLE = INSTALLER.TRIPLE
EXECUTABLES = INSTALLER.EXECUTABLES
PRODUCTS = INSTALLER.PRODUCTS

STUB_TOOLS_MJS = """
import { accessSync, constants, readFileSync, readdirSync, statSync } from "node:fs";
import { createHash } from "node:crypto";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const EXEC = new Set(["contract", "exact-web-js", "exact-filesystem"]);
const sha = (b) => createHash("sha256").update(b).digest("hex");

export function fromSet(name, source, env, opts = {}) {
  if (source !== "built" || !opts.requireVerifiedBuild || !opts.rehash) return null;
  const cache = resolve(env.HOME, ".cache/exact/tools/x86_64-unknown-linux-gnu");
  for (const entry of readdirSync(cache).filter((n) => !n.includes("."))) {
    const dir = resolve(cache, entry);
    const manifest = JSON.parse(readFileSync(resolve(dir, "manifest.json"), "utf8"));
    const prod = manifest.products?.[name];
    if (!prod || manifest.source !== "built" || manifest.verifiedBuild !== true) continue;
    const p = resolve(dir, prod.file);
    if (!statSync(p).isFile()) continue;
    if (EXEC.has(name)) accessSync(p, constants.X_OK);
    if (prod.inputs.some(([f, h]) => sha(readFileSync(resolve(ROOT, f))) !== h)) continue;
    return { path: p, set: { dir, manifest }, product: prod };
  }
  return null;
}

export function setMetadata(set) {
  const rec = set?.manifest?.metadata;
  if (!rec?.inputs?.length) return null;
  if (rec.inputs.some(([f, h]) => sha(readFileSync(resolve(ROOT, f))) !== h)) return null;
  return rec.record ?? null;
}
"""


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def make_checkout(root: Path) -> tuple[str, str]:
    (root / "scripts").mkdir(parents=True)
    input_bytes = b"exact-input-v1\n"
    (root / "input.txt").write_bytes(input_bytes)
    (root / "scripts" / "tools.mjs").write_text(STUB_TOOLS_MJS, encoding="utf-8")
    git_env = {
        "PATH": os.environ.get("PATH", ""),
        "HOME": str(root),
        "GIT_CONFIG_GLOBAL": "/dev/null",
        "GIT_CONFIG_SYSTEM": "/dev/null",
    }
    subprocess.run(["git", "-C", str(root), "init", "-q", "-b", "main"], env=git_env, check=True)
    subprocess.run(["git", "-C", str(root), "add", "."], env=git_env, check=True)
    subprocess.run(
        [
            "git", "-C", str(root),
            "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
            "-c", "commit.gpgSign=false", "commit", "-qm", "init",
        ],
        env=git_env, check=True,
    )
    commit = subprocess.run(
        ["git", "-C", str(root), "rev-parse", "HEAD"],
        capture_output=True, text=True, env=git_env, check=True,
    ).stdout.strip()
    return commit, sha256_bytes(input_bytes)


def make_payloads(sentinel: Path) -> dict[str, bytes]:
    script = f"#!/bin/sh\necho ran > {sentinel}\n".encode("utf-8")
    wasm = b"\x00asm\x01\x00\x00\x00"
    return {
        name: (script if name in EXECUTABLES else wasm) + name.encode("utf-8")
        for name in PRODUCTS
    }


def make_manifest(
    payloads: dict[str, bytes],
    commit: str,
    input_sha: str,
    *,
    source: str = "built",
    verified_build: bool = True,
    meta_sha: str | None = None,
) -> dict[str, object]:
    products = {
        name: {
            "file": name,
            "crate": "exact-demo",
            "target": TRIPLE,
            "inputs": [["input.txt", input_sha]],
            "closure": ["exact-demo 0.1.0 path"],
            "workspace": input_sha,
            "sha256": sha256_bytes(payloads[name]),
            "size": len(payloads[name]),
        }
        for name in PRODUCTS
    }
    return {
        "version": 1,
        "triple": TRIPLE,
        "commit": commit,
        "source": source,
        "verifiedBuild": verified_build,
        "built": 1766200000000,
        "products": products,
        "metadata": {
            "record": {"packages": [], "resolve": {"nodes": []}},
            "inputs": [["input.txt", meta_sha or input_sha]],
        },
    }


def write_tar_gz(
    dest: Path,
    manifest_bytes: bytes,
    payloads: dict[str, bytes],
    *,
    prefix: str = "",
    include_root: bool = False,
    modes: dict[str, int] | None = None,
    extras: list[tuple[tarfile.TarInfo, bytes | None]] | None = None,
    omit: set[str] | None = None,
) -> str:
    mode_map = modes or {}
    skipped = omit or set()
    with tarfile.open(dest, "w:gz") as tf:
        if include_root:
            root_info = tarfile.TarInfo("./")
            root_info.type = tarfile.DIRTYPE
            root_info.mode = 0o755
            tf.addfile(root_info)
        for name, body in [("manifest.json", manifest_bytes)] + [(n, payloads[n]) for n in PRODUCTS]:
            if name in skipped:
                continue
            info = tarfile.TarInfo(f"{prefix}{name}")
            info.size = len(body)
            info.mode = mode_map.get(name, 0o755 if name in EXECUTABLES else 0o644)
            tf.addfile(info, io.BytesIO(body))
        for info, body in extras or []:
            tf.addfile(info, io.BytesIO(body) if body is not None else None)
    return sha256_bytes(dest.read_bytes())


def invoke_in_process(args: list[str], commit: str, home: Path) -> tuple[int, str, str]:
    stdout, stderr = io.StringIO(), io.StringIO()
    with (
        mock.patch.object(INSTALLER, "PINNED_COMMIT", commit),
        mock.patch.dict(os.environ, {"HOME": str(home)}, clear=False),
        contextlib.redirect_stdout(stdout),
        contextlib.redirect_stderr(stderr),
    ):
        rc = INSTALLER.main(args)
    return rc, stdout.getvalue(), stderr.getvalue()


class InstallExactTest(unittest.TestCase):
    def test_pin_matches_studio_script(self) -> None:
        studio_script = (REPO_ROOT / "apps/studio/scripts/exact-studio.sh").read_text(encoding="utf-8")
        match = re.search(r"^revision=([0-9a-f]{40})$", studio_script, re.MULTILINE)
        self.assertIsNotNone(match)
        assert match is not None
        self.assertEqual(INSTALLER.PINNED_COMMIT, match.group(1))

    def test_install_repeat_preserve_others_and_fail_closed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            checkout, home = base / "exact", base / "home"
            sentinel = base / "ran"
            commit, input_sha = make_checkout(checkout)
            payloads = make_payloads(sentinel)
            manifest_bytes = json.dumps(make_manifest(payloads, commit, input_sha)).encode("utf-8")
            arc = base / "exact-tools.tar.gz"
            sha = write_tar_gz(arc, manifest_bytes, payloads, prefix="./", include_root=True)
            set_id = sha[:24]

            tools_root = home / ".cache/exact/tools" / TRIPLE
            other = tools_root / ("0" * 24)
            other.mkdir(parents=True)
            (other / "manifest.json").write_text('{"keep":true}\n', encoding="utf-8")
            sibling = home / ".cache/exact/other/keep.txt"
            sibling.parent.mkdir(parents=True)
            sibling.write_text("untouched", encoding="utf-8")

            rc, out, err = invoke_in_process(
                ["--archive", str(arc), "--sha256", sha, "--checkout", str(checkout)], commit, home
            )
            self.assertEqual(rc, 0, err)
            self.assertIn("installed", out)
            self.assertFalse(sentinel.exists())
            dest = tools_root / set_id
            self.assertEqual(sorted(p.name for p in tools_root.iterdir()), sorted([other.name, set_id]))
            self.assertEqual((dest / "manifest.json").read_bytes(), manifest_bytes)
            self.assertEqual(stat.S_IMODE((dest / "manifest.json").lstat().st_mode), 0o644)
            for name in PRODUCTS:
                self.assertEqual((dest / name).read_bytes(), payloads[name])
                expected_mode = 0o755 if name in EXECUTABLES else 0o644
                self.assertEqual(stat.S_IMODE((dest / name).lstat().st_mode), expected_mode)

            rc2, out2, err2 = invoke_in_process(
                ["--archive", str(arc), "--sha256", sha, "--checkout", str(checkout), "--home", str(home)],
                commit,
                base / "unused",
            )
            self.assertEqual(rc2, 0, err2)
            self.assertIn("already-installed", out2)
            self.assertEqual((other / "manifest.json").read_text(encoding="utf-8"), '{"keep":true}\n')
            self.assertEqual(sibling.read_text(encoding="utf-8"), "untouched")

            (dest / "contract").write_bytes(b"different")
            rc3, _, err3 = invoke_in_process(
                ["--archive", str(arc), "--sha256", sha, "--checkout", str(checkout)], commit, home
            )
            self.assertNotEqual(rc3, 0)
            self.assertIn("existing destination differs", err3)
            self.assertEqual((dest / "contract").read_bytes(), b"different")

    def test_corrupt_sha_wrong_commit_and_sdk_mismatches(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            checkout, home = base / "exact", base / "home"
            commit, input_sha = make_checkout(checkout)
            payloads = make_payloads(base / "ran")

            corrupt = base / "corrupt.tar.gz"
            corrupt.write_bytes(b"not gzip")
            rc, _, err = invoke_in_process(
                ["--archive", str(corrupt), "--sha256", sha256_bytes(b"not gzip"), "--checkout", str(checkout)],
                commit,
                home,
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("corrupt tar.gz", err)

            arc = base / "ok.tar.gz"
            manifest = make_manifest(payloads, commit, input_sha)
            sha = write_tar_gz(arc, json.dumps(manifest).encode("utf-8"), payloads)

            cli = subprocess.run(
                [sys.executable, "-B", str(INSTALLER_PATH), "--archive", str(arc), "--sha256", sha, "--checkout", str(checkout), "--home", str(home)],
                capture_output=True, text=True, check=False,
            )
            self.assertNotEqual(cli.returncode, 0)
            self.assertIn("checkout HEAD must equal", cli.stderr)

            rc, _, err = invoke_in_process(
                ["--archive", str(arc), "--sha256", "0" * 64, "--checkout", str(checkout)], commit, home
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("archive sha256", err)

            wrong_commit_arc = base / "wrong-commit.tar.gz"
            wrong_commit_sha = write_tar_gz(
                wrong_commit_arc, json.dumps(make_manifest(payloads, "a" * 40, input_sha)).encode("utf-8"), payloads
            )
            rc, _, err = invoke_in_process(
                ["--archive", str(wrong_commit_arc), "--sha256", wrong_commit_sha, "--checkout", str(checkout)],
                commit,
                home,
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("manifest commit", err)

            bad_prod = make_manifest(payloads, commit, input_sha)
            bad_prod["products"]["contract"]["sha256"] = "f" * 64
            bad_prod_arc = base / "bad-prod.tar.gz"
            bad_prod_sha = write_tar_gz(bad_prod_arc, json.dumps(bad_prod).encode("utf-8"), payloads)
            rc, _, err = invoke_in_process(
                ["--archive", str(bad_prod_arc), "--sha256", bad_prod_sha, "--checkout", str(checkout)],
                commit,
                home,
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("product 'contract' sha256", err)

            dup_arc = base / "dup.tar.gz"
            dup_sha = write_tar_gz(dup_arc, b'{"version":1,"version":1}', payloads)
            rc, _, err = invoke_in_process(
                ["--archive", str(dup_arc), "--sha256", dup_sha, "--checkout", str(checkout)], commit, home
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("repeats key", err)

            bad_meta_arc = base / "bad-meta.tar.gz"
            bad_meta_sha = write_tar_gz(
                bad_meta_arc,
                json.dumps(make_manifest(payloads, commit, input_sha, meta_sha="0" * 64)).encode("utf-8"),
                payloads,
            )
            rc, _, err = invoke_in_process(
                ["--archive", str(bad_meta_arc), "--sha256", bad_meta_sha, "--checkout", str(checkout)],
                commit,
                home,
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("SDK metadata check failed", err)

            (checkout / "input.txt").write_bytes(b"changed\n")
            rc, _, err = invoke_in_process(
                ["--archive", str(arc), "--sha256", sha, "--checkout", str(checkout)], commit, home
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("SDK input check failed", err)
            tools_root = home / ".cache/exact/tools" / TRIPLE
            if tools_root.exists():
                self.assertEqual(list(tools_root.iterdir()), [])

    def test_extra_unsafe_members_and_symlink_destination(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            checkout = base / "exact"
            commit, input_sha = make_checkout(checkout)
            payloads = make_payloads(base / "ran")
            manifest_bytes = json.dumps(make_manifest(payloads, commit, input_sha)).encode("utf-8")

            def reg(name: str, data: bytes = b"x", mode: int = 0o644) -> tuple[tarfile.TarInfo, bytes]:
                info = tarfile.TarInfo(name)
                info.size = len(data)
                info.mode = mode
                return info, data

            sym = tarfile.TarInfo("contract")
            sym.type, sym.linkname, sym.mode = tarfile.SYMTYPE, "/bin/sh", 0o777
            lnk = tarfile.TarInfo("contract")
            lnk.type, lnk.linkname, lnk.mode = tarfile.LNKTYPE, "exact-web-js", 0o755
            fifo = tarfile.TarInfo("fifo")
            fifo.type, fifo.mode = tarfile.FIFOTYPE, 0o644

            cases = [
                ("license-inside-tar", {"extras": [reg("LICENSE")]}, "unexpected archive member"),
                ("traversal", {"extras": [reg("../escape")]}, "unexpected archive member"),
                ("absolute", {"extras": [reg("/tmp/escape")]}, "unexpected archive member"),
                ("nested", {"extras": [reg("sub/file")]}, "unexpected archive member"),
                ("symlink", {"omit": {"contract"}, "extras": [(sym, None)]}, "non-regular"),
                ("hardlink", {"omit": {"contract"}, "extras": [(lnk, None)]}, "non-regular"),
                ("fifo", {"extras": [(fifo, None)]}, "non-regular"),
                ("duplicate", {"extras": [reg("./contract", payloads["contract"], 0o755)]}, "duplicate"),
                ("missing", {"omit": {"textflow.wasm"}}, "missing required files"),
                ("setuid", {"modes": {"contract": 0o4755}}, "unsafe mode"),
                ("world-writable", {"modes": {"manifest.json": 0o666}}, "unsafe mode"),
                ("non-exec-bin", {"modes": {"contract": 0o644}}, "missing required mode bits"),
            ]
            for label, kwargs, expected in cases:
                with self.subTest(label=label):
                    home = base / f"h-{label}"
                    arc = base / f"{label}.tar.gz"
                    sha = write_tar_gz(arc, manifest_bytes, payloads, **kwargs)
                    rc, _, err = invoke_in_process(
                        ["--archive", str(arc), "--sha256", sha, "--checkout", str(checkout)], commit, home
                    )
                    self.assertNotEqual(rc, 0)
                    self.assertIn(expected, err)
                    self.assertFalse((home / ".cache").exists())

            home = base / "h-symlink-dest"
            arc = base / "good.tar.gz"
            sha = write_tar_gz(arc, manifest_bytes, payloads)
            victim = base / "victim"
            victim.mkdir()
            (victim / "keep").write_text("safe", encoding="utf-8")
            tools_root = home / ".cache/exact/tools" / TRIPLE
            tools_root.mkdir(parents=True)
            (tools_root / sha[:24]).symlink_to(victim)
            rc, _, err = invoke_in_process(
                ["--archive", str(arc), "--sha256", sha, "--checkout", str(checkout)], commit, home
            )
            self.assertNotEqual(rc, 0)
            self.assertIn("refusing symlink destination", err)
            self.assertEqual((victim / "keep").read_text(encoding="utf-8"), "safe")

    def test_bounded_tar_enumeration_and_isolated_bun_invocation(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            checkout, home = base / "exact", base / "home"
            commit, input_sha = make_checkout(checkout)
            payloads = make_payloads(base / "ran")
            manifest_bytes = json.dumps(make_manifest(payloads, commit, input_sha)).encode("utf-8")

            arc = base / "good.tar.gz"
            sha = write_tar_gz(arc, manifest_bytes, payloads)
            real_next = tarfile.TarFile.next
            next_calls = 0

            def counting_next(self):
                nonlocal next_calls
                next_calls += 1
                return real_next(self)

            with (
                mock.patch.object(INSTALLER, "MAX_MEMBERS", 4),
                mock.patch.object(
                    tarfile.TarFile, "getmembers", side_effect=AssertionError("getmembers must not be called")
                ),
                mock.patch.object(tarfile.TarFile, "next", counting_next),
            ):
                rc, _, err = invoke_in_process(
                    ["--archive", str(arc), "--sha256", sha, "--checkout", str(checkout)], commit, home
                )
            self.assertNotEqual(rc, 0)
            self.assertIn("too many members", err)
            self.assertEqual(next_calls, 6)

            real_run = subprocess.run
            bun_calls: list[tuple[list[str], str | None]] = []

            def spy_run(cmd, *args, **kwargs):
                if isinstance(cmd, list) and cmd and Path(cmd[0]).name == "bun":
                    bun_calls.append((cmd, kwargs.get("cwd")))
                return real_run(cmd, *args, **kwargs)

            with (
                mock.patch.object(
                    tarfile.TarFile, "getmembers", side_effect=AssertionError("getmembers must not be called")
                ),
                mock.patch.object(INSTALLER.subprocess, "run", side_effect=spy_run),
            ):
                rc, out, err = invoke_in_process(
                    ["--archive", str(arc), "--sha256", sha, "--checkout", str(checkout)], commit, home
                )
            self.assertEqual(rc, 0, err)
            self.assertIn("installed", out)
            self.assertEqual(len(bun_calls), 1)
            cmd, cwd = bun_calls[0]
            self.assertEqual(cmd[1:4], ["--no-env-file", "--no-install", "-e"])
            self.assertEqual(cwd, str(checkout.resolve()))


if __name__ == "__main__":
    unittest.main()
