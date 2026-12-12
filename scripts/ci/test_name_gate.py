#!/usr/bin/env python3

import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "name_gate.py"
SALT = "test-salt"


def digest(kind, text):
    return hashlib.sha256(f"{SALT}\0{kind}\0{text}".encode()).hexdigest()[:16]


TERMS = {
    "format": "norn-name-gate/1",
    "salt": SALT,
    "word_lengths": [1, 2],
    "words": [
        {"hash": digest("ci", "zorblax"), "id": "R1"},
        {"hash": digest("cs", "QX"), "id": "R2"},
        {"hash": digest("ci", "velvet harbour"), "id": "R3"},
    ],
    "raw_anchors": [
        {"first": "s", "fold": True, "word": False, "length": 15},
        {"first": "o", "fold": True, "word": True, "length": 9},
    ],
    "raw": [
        {"hash": digest("ci", "secret-ops-repo"), "id": "R4"},
        {"hash": digest("wci", "omni-desk"), "id": "R5"},
    ],
}


def run(*args, cwd, data=None):
    return subprocess.run(args, cwd=cwd, input=data, capture_output=True, text=True, check=False)


class NameGateTest(unittest.TestCase):
    def setUp(self):
        self.scratch = tempfile.TemporaryDirectory()
        self.root = Path(self.scratch.name)
        (self.root / ".github").mkdir()
        (self.root / ".github/name-gate.json").write_text(json.dumps(TERMS))
        run("git", "init", "-q", "-b", "main", cwd=self.root)
        run("git", "config", "user.email", "t@example.invalid", cwd=self.root)
        run("git", "config", "user.name", "t", cwd=self.root)
        self.write("README.md", "clean\n")
        self.base = self.commit()

    def tearDown(self):
        self.scratch.cleanup()

    def write(self, path, text):
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(text if isinstance(text, bytes) else text.encode())

    def commit(self):
        run("git", "add", "-A", cwd=self.root)
        run("git", "commit", "-q", "-m", "c", cwd=self.root)
        return run("git", "rev-parse", "HEAD", cwd=self.root).stdout.strip()

    def gate(self, *args, data=None):
        return run(sys.executable, "-I", str(SCRIPT), "--root", str(self.root), *args, cwd=self.root, data=data)

    def test_text_table(self):
        cases = [
            ("nothing private here", 0, []),
            ("Zorblax wrote it", 1, ["text:1: matches private term R1"]),
            ("zorblaxian is fine", 0, []),
            ("QX said", 1, ["text:1: matches private term R2"]),
            ("qx or QXR is fine", 0, []),
            ("near the\nVelvet   Harbour", 1, ["text:2: matches private term R3"]),
            ("velvet\nharbour", 1, ["text:1: matches private term R3"]),
            ("velvet-harbourside", 0, []),
            ("see SECRET-OPS-REPOSITORY", 1, ["text:1: matches private term R4"]),
            ("omni-desk ships", 1, ["text:1: matches private term R5"]),
            ("omni-desks and xomni-desk", 0, []),
            ("token ghp_" + "a" * 36, 1, ["text:1: matches private term secret-github-token"]),
            ("as the lead " + "ruling said", 1, ["text:1: matches private term residue-ruling"]),
            ("fixed in r" + "ound 2 after review", 1, ["text:1: matches private term residue-round"]),
            ("the " + "T3" + "-NUM-1 encoding", 1, ["text:1: matches private term residue-task-id"]),
            ("const D10: Decimal = dec!(10);", 0, []),
        ]
        for text, code, lines in cases:
            with self.subTest(text=text):
                done = self.gate("text", data=text)
                self.assertEqual(done.returncode, code, done.stderr)
                self.assertEqual([line for line in done.stderr.splitlines() if line.startswith("text:")], lines)
                self.assertNotIn(text, done.stderr)

    def test_changed_files_paths_and_binary_runs(self):
        self.write("docs/zorblax.md", "clean\n")
        self.write("crates/a.rs", "// clean\n")
        self.write("assets/blob.bin", b"\x00\x01Velvet Harbour\x00\xff")
        head = self.commit()
        done = self.gate("changed", "--base", self.base, "--rev", head)
        self.assertEqual(done.returncode, 1)
        self.assertIn("docs/zorblax.md (path):0: matches private term R1", done.stderr)
        self.assertIn("assets/blob.bin:1: matches private term R3", done.stderr)
        self.assertNotIn("crates/a.rs", done.stderr)
        self.assertEqual(self.gate("changed", "--base", head, "--rev", head).returncode, 0)

    def test_tree_and_a_bad_terms_file(self):
        self.assertEqual(self.gate("tree").returncode, 0)
        (self.root / ".github/name-gate.json").write_text("{}")
        self.assertEqual(self.gate("tree").returncode, 2)


class MergePreflight(unittest.TestCase):
    def test_committed_tree_and_conflict_isolation(self):
        source = Path(__file__).resolve().parents[2]
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp) / "repo"
            repo.mkdir()
            env = dict(os.environ, XDG_CACHE_HOME=tmp, NORN_GUARD_BIN=str(Path(tmp) / "guard"))
            formatter = Path(tmp) / "rustfmt"
            formatter.write_text('#!/bin/sh\ntest "$1" = --version\n')
            formatter.chmod(0o755)
            env["PATH"] = tmp + os.pathsep + env["PATH"]

            def git(*args):
                return subprocess.check_output(["git", *args], cwd=repo, text=True, env=env).strip()

            git("init", "-q")
            git("config", "user.email", "test@localhost")
            git("config", "user.name", "test")
            for name in ["scripts/ci/name_gate.py", ".github/name-gate.json"]:
                (repo / name).parent.mkdir(parents=True, exist_ok=True)
                (repo / name).write_bytes((source / name).read_bytes())
            (repo / ".github/name-gate.json").write_text(json.dumps(TERMS))
            guard = Path(env["NORN_GUARD_BIN"])
            guard.write_text("""#!/usr/bin/env bash
set -eu
case $1 in
  --help) echo 'local --merge' ;;
  local) test "$(cat feature)" = committed && test -f upstream && test -f partner || exit 1 ;;
  report) test "$2" = --tests && test ! -f blocked ;;
  *) exit 2 ;;
esac
""")
            guard.chmod(0o755)
            git("add", ".")
            git("commit", "-qm", "root")
            git("switch", "-qc", "base")
            (repo / "upstream").write_text("base")
            git("add", ".")
            git("commit", "-qm", "upstream")
            git("switch", "-qc", "partner", "HEAD^")
            (repo / "partner").write_text("partner")
            git("add", "partner")
            git("commit", "-qm", "partner")
            git("switch", "-qc", "candidate", "HEAD^")
            for file, value, expected in [("feature", "committed", 0), ("term.md", "zorblax", 1),
                                           ("term.md", "clean", 0), ("blocked", "ratchet", 1),
                                           ("upstream", "conflict", 1)]:
                (repo / file).write_text(value)
                git("add", file)
                git("commit", "-qm", file)
                (repo / "feature").write_text("uncommitted")
                before = git("worktree", "list", "--porcelain")
                result = subprocess.run(["bash", str(source / "scripts/githooks/pre-push"), "--merge", "base", "partner"],
                                        cwd=repo, env=env, text=True, capture_output=True, check=False)
                self.assertEqual(result.returncode, expected, result.stderr)
                if file == "upstream":
                    self.assertIn("CONFLICT", result.stderr)
                    self.assertIn("conflict between base and HEAD", result.stderr)
                self.assertEqual(before, git("worktree", "list", "--porcelain"))
                self.assertEqual((repo / "feature").read_text(), "uncommitted")
                self.assertFalse(list((Path(tmp) / "agent-scratch").iterdir()))


if __name__ == "__main__":
    unittest.main()
