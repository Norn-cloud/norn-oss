#!/usr/bin/env python3

from __future__ import annotations

import argparse
import codecs
import hashlib
import json
import re
import subprocess
import sys
import unicodedata
from pathlib import Path

TERMS = ".github/name-gate.json"
TOKEN = re.compile(r"[A-Za-z0-9]+")
ALNUM = re.compile(r"[A-Za-z0-9]")
SECRETS = (
    ("secret-aws-access-key", r"(?<![A-Z0-9])(?:AKIA|ASIA)(?![0-9A-Z]{9}EXAMPLE)[0-9A-Z]{16}(?![A-Z0-9])"),
    ("secret-github-token", r"(?<![A-Za-z0-9])gh[pousr]_[A-Za-z0-9]{36,}"),
    ("secret-github-pat", r"github_pat_[A-Za-z0-9_]{40,}"),
    ("secret-private-key", r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----"),
    ("secret-slack-token", r"xox[abprs]-[A-Za-z0-9-]{10,}"),
    ("secret-anthropic-key", r"sk-ant-[A-Za-z0-9_-]{20,}"),
    ("secret-openai-key", r"(?<![A-Za-z0-9_-])sk-(?:proj-)?[A-Za-z0-9]{32,}"),
    ("secret-google-api-key", r"AIza[0-9A-Za-z_-]{35}"),
    ("secret-stripe-live-key", r"(?:sk|rk)_live_[A-Za-z0-9]{16,}"),
    ("secret-bearer-jwt", r"eyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{32,}"),
)

RESIDUE = (
    ("residue-reviewer", r"\b(?:S[o]l|F[a]ble|A[s]tra|C[o]deRabbit|C[o]derabbit|c[o]derabbit|G[r]eptile)\b"),
    ("residue-round", r"\b[Rr][o]und \d+\b|\b[rR]\d{1,2} [SB]\d+\b"),
    ("residue-lane", r"\b[Ll][a]ne[- ](?:[A-Z][A-Z0-9]*\b|[a-z]\b|[a-z]+-\d+\b)|\(agent, pr[o]posed\)"),
    ("residue-ruling", r"\b(?:[Cc][o]ordinator|[Oo]wner|[Ll]ead) (?:r[u]ling|d[e]cision|d[e]cisions|q[u]ote)\b|\(c[o]ordinator\)"),
    ("residue-decision-id", r"(?<!const )(?<!Number\()\b[D]\d{2,3}\b(?!:)"),
    ("residue-task-id", r"(?<![-\w/])[T]\d+-[A-Z][A-Z0-9]*(?:-\d+[a-z]?)?\b"),
    ("residue-slice", r"\b(?:this|next|the next|a later) s[l]ice\b"),
    ("residue-cloudflare-account", r"(?i:account[_ -]?id)\W{0,8}[0-9a-f]{32}\b|accounts/[0-9a-f]{32}\b"),
)


class Refused(Exception):
    pass


def digest(salt: str, kind: str, text: str) -> str:
    return hashlib.sha256(f"{salt}\0{kind}\0{text}".encode("utf-8", "surrogateescape")).hexdigest()[:16]


class Terms:
    def __init__(self, document: dict):
        if document.get("format") != "norn-name-gate/1" or not isinstance(document.get("salt"), str) or not document["salt"]:
            raise Refused(f"{TERMS}: not a norn-name-gate/1 document with a salt")
        self.salt = document["salt"]
        self.words = {entry["hash"]: entry["id"] for entry in document.get("words", [])}
        self.lengths = sorted({int(n) for n in document.get("word_lengths", [])})
        self.raw = {entry["hash"]: entry["id"] for entry in document.get("raw", [])}
        self.anchors: dict[tuple[str, bool, bool], set[int]] = {}
        for anchor in document.get("raw_anchors", []):
            self.anchors.setdefault((anchor["first"], bool(anchor["fold"]), bool(anchor["word"])), set()).add(int(anchor["length"]))
        self.secrets = [(name, re.compile(pattern)) for name, pattern in SECRETS + RESIDUE]

    def scan(self, text: str) -> list[tuple[int, str]]:
        text = unicodedata.normalize("NFKC", text)
        starts = [0] + [found.end() for found in re.finditer("\n", text)]
        line = lambda offset: next(i for i in range(len(starts), 0, -1) if starts[i - 1] <= offset)
        hits = []
        tokens = [(found.start(), found.group(0)) for found in TOKEN.finditer(text)]
        for n in self.lengths:
            for index in range(len(tokens) - n + 1):
                window = [token for _, token in tokens[index:index + n]]
                for kind, words in (("cs", window), ("ci", [token.lower() for token in window])):
                    found = self.words.get(digest(self.salt, kind, " ".join(words)))
                    if found:
                        hits.append((line(tokens[index][0]), found))
        folded = text.lower()
        for (first, fold, word), lengths in self.anchors.items():
            source = folded if fold else text
            kind = ("w" if word else "") + ("ci" if fold else "cs")
            for start in (match.start() for match in re.finditer(re.escape(first), source)):
                if word and start and ALNUM.match(source, start - 1):
                    continue
                for length in lengths:
                    if word and ALNUM.match(source, start + length):
                        continue
                    found = self.raw.get(digest(self.salt, kind, source[start:start + length]))
                    if found:
                        hits.append((line(start), found))
        for name, pattern in self.secrets:
            hits += [(line(found.start()), name) for found in pattern.finditer(text)]
        return sorted(set(hits))


def decode(body: bytes) -> str:
    for bom, codec in ((codecs.BOM_UTF32_LE, "utf-32-le"), (codecs.BOM_UTF32_BE, "utf-32-be"), (codecs.BOM_UTF8, "utf-8"), (codecs.BOM_UTF16_LE, "utf-16-le"), (codecs.BOM_UTF16_BE, "utf-16-be")):
        if body.startswith(bom):
            try:
                return body[len(bom):].decode(codec)
            except UnicodeDecodeError:
                break
    if b"\0" not in body:
        try:
            return body.decode("utf-8")
        except UnicodeDecodeError:
            pass
    runs = [found.group(0).decode("latin-1") for found in re.finditer(rb"[\x20-\x7e\t]{2,}", body)]
    runs += [found.group(0).decode("utf-16-le") for found in re.finditer(rb"(?:[\x20-\x7e]\x00){2,}", body)]
    runs += [found.group(0).decode("utf-16-be") for found in re.finditer(rb"(?:\x00[\x20-\x7e]){2,}", body)]
    return "\n".join(runs)


def git(root: Path, *args: str, data: bytes | None = None) -> bytes:
    done = subprocess.run(["git", "-C", str(root), *args], input=data, capture_output=True, check=False)
    if done.returncode != 0:
        raise Refused(f"git {args[0]}: {done.stderr.decode(errors='replace').strip()}")
    return done.stdout


def blobs(root: Path, rev: str, paths: list[str]) -> dict[str, bytes]:
    if any("\n" in path for path in paths):
        raise Refused("a path holds a newline")
    request = "".join(f"{rev}:{path}\n" for path in paths).encode("utf-8", "surrogateescape")
    stream = git(root, "cat-file", "--batch", data=request)
    out, offset = {}, 0
    for path in paths:
        end = stream.index(b"\n", offset)
        header = stream[offset:end].split()
        offset = end + 1
        if len(header) == 3:
            size = int(header[2])
            if header[1] == b"blob":
                out[path] = stream[offset:offset + size]
            offset += size + 1
    return out


def report(label: str, hits: list[tuple[int, str]]) -> list[str]:
    return [f"{label}:{line}: matches private term {term}" for line, term in hits]


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(prog="name_gate")
    parser.add_argument("--root", type=Path, default=Path.cwd())
    parser.add_argument("--terms", type=Path)
    commands = parser.add_subparsers(dest="command", required=True)
    changed = commands.add_parser("changed")
    changed.add_argument("--base", required=True)
    changed.add_argument("--rev", default="HEAD")
    whole = commands.add_parser("tree")
    whole.add_argument("--rev", default="HEAD")
    commands.add_parser("text")
    args = parser.parse_args(argv)
    try:
        terms_path = args.terms or args.root / TERMS
        terms = Terms(json.loads(Path(terms_path).read_text(encoding="utf-8")))
        problems = []
        if args.command == "text":
            problems += report("text", terms.scan(sys.stdin.read()))
        else:
            if args.command == "changed":
                listing = git(args.root, "diff", "--no-renames", "--diff-filter=d", "--name-only", "-z", f"{args.base}...{args.rev}")
            else:
                listing = git(args.root, "ls-tree", "-r", "-z", "--name-only", "--full-tree", args.rev)
            paths = sorted(path.decode("utf-8", "surrogateescape") for path in listing.split(b"\0") if path)
            for path, body in blobs(args.root, args.rev, paths).items():
                problems += report(f"{path} (path)", [(0, term) for _, term in terms.scan(path)])
                problems += report(path, terms.scan(decode(body)))
    except (Refused, OSError, ValueError, KeyError) as error:
        print(f"name gate: {error}", file=sys.stderr)
        return 2
    for problem in problems:
        print(problem, file=sys.stderr)
    if problems:
        print(f"name gate: {len(problems)} match(es); the matched text is not printed", file=sys.stderr)
        return 1
    print("name gate: no private terms")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
