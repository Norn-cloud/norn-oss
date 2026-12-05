#!/usr/bin/env python3

from __future__ import annotations

import argparse
from bisect import bisect_right
import codecs
from concurrent.futures import ProcessPoolExecutor
import hashlib
import json
import os
import re
import subprocess
import sys
import unicodedata
from pathlib import Path

TERMS = ".github/name-gate.json"
TOKEN = re.compile(r"[A-Za-z0-9]+")
BINARY_LATIN1 = re.compile(rb"[\x20-\x7e\t]{2,}")
BINARY_UTF16LE = re.compile(rb"(?:[\x20-\x7e]\x00){2,}")
BINARY_UTF16BE = re.compile(rb"(?:\x00[\x20-\x7e]){2,}")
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
    ("residue-decision-id", r"(?<!const )(?<!Number\()\b[D]\d{2,3}\b"),
    ("residue-task-id", r"(?<![-\w/])[T]\d+-[A-Z][A-Z0-9]*(?:-\d+[a-z]?)?\b"),
    ("residue-slice", r"\b(?:this|next|the next|a later) s[l]ice\b"),
    ("residue-cloudflare-account", r"(?i:account[_ -]?id)\W{0,8}[0-9a-f]{32}\b|accounts/[0-9a-f]{32}\b"),
)

_CACHE_LIMIT = 131_072
_WORKER_TERMS: Terms | None = None


class Refused(Exception):
    pass


def _is_ascii_alnum(ch: str) -> bool:
    return ch.isascii() and ch.isalnum()


class Terms:
    def __init__(self, document: dict):
        if document.get("format") != "norn-name-gate/1" or not isinstance(document.get("salt"), str) or not document["salt"]:
            raise Refused(f"{TERMS}: not a norn-name-gate/1 document with a salt")
        self.salt = document["salt"]
        self.words = {entry["hash"]: entry["id"] for entry in document.get("words", [])}
        self.lengths = sorted({int(n) for n in document.get("word_lengths", [])})
        self.raw = {entry["hash"]: entry["id"] for entry in document.get("raw", [])}
        anchors: dict[tuple[str, bool, bool], set[int]] = {}
        for anchor in document.get("raw_anchors", []):
            anchors.setdefault((anchor["first"], bool(anchor["fold"]), bool(anchor["word"])), set()).add(int(anchor["length"]))
        self.anchors = [
            (first, fold, word, ("w" if word else "") + ("ci" if fold else "cs"), tuple(sorted(lengths)))
            for (first, fold, word), lengths in anchors.items()
        ]
        self.secrets = [(name, re.compile(pattern)) for name, pattern in SECRETS + RESIDUE]
        self._any_secret = re.compile("|".join(f"(?:{pattern})" for _, pattern in SECRETS + RESIDUE))
        self._hash_prefixes = {
            kind: hashlib.sha256(f"{self.salt}\0{kind}\0".encode("utf-8", "surrogateescape"))
            for kind in ("cs", "ci", "wcs", "wci")
        }
        self._word_cache: dict[str, dict[str, str | None]] = {"cs": {}, "ci": {}}
        self._raw_cache: dict[str, dict[str, str | None]] = {"cs": {}, "ci": {}, "wcs": {}, "wci": {}}

    def _lookup_word(self, kind: str, phrase: str) -> str | None:
        cache = self._word_cache[kind]
        sentinel = cache.get(phrase, False)
        if sentinel is not False:
            return sentinel
        h = self._hash_prefixes[kind].copy()
        h.update(phrase.encode("utf-8", "surrogateescape"))
        hit = self.words.get(h.hexdigest()[:16])
        if len(cache) < _CACHE_LIMIT:
            cache[phrase] = hit
        return hit

    def _lookup_raw(self, kind: str, candidate: str) -> str | None:
        cache = self._raw_cache[kind]
        sentinel = cache.get(candidate, False)
        if sentinel is not False:
            return sentinel
        h = self._hash_prefixes[kind].copy()
        h.update(candidate.encode("utf-8", "surrogateescape"))
        hit = self.raw.get(h.hexdigest()[:16])
        if len(cache) < _CACHE_LIMIT:
            cache[candidate] = hit
        return hit

    def scan(self, text: str) -> list[tuple[int, str]]:
        if not text.isascii():
            text = unicodedata.normalize("NFKC", text)
        raw_hits: list[tuple[int, str]] = []
        if self.lengths and self.words:
            tokens = [(found.start(), found.group(0)) for found in TOKEN.finditer(text)]
            total = len(tokens)
            lookup_word = self._lookup_word
            if total:
                tok_cs = [t for _, t in tokens]
                tok_ci = [t.lower() for t in tok_cs]
                for n in self.lengths:
                    if n == 1:
                        for idx in range(total):
                            hit = lookup_word("cs", tok_cs[idx])
                            if hit is not None:
                                raw_hits.append((tokens[idx][0], hit))
                            hit = lookup_word("ci", tok_ci[idx])
                            if hit is not None:
                                raw_hits.append((tokens[idx][0], hit))
                    elif n == 2 and total >= 2:
                        for idx in range(total - 1):
                            hit = lookup_word("cs", f"{tok_cs[idx]} {tok_cs[idx + 1]}")
                            if hit is not None:
                                raw_hits.append((tokens[idx][0], hit))
                            hit = lookup_word("ci", f"{tok_ci[idx]} {tok_ci[idx + 1]}")
                            if hit is not None:
                                raw_hits.append((tokens[idx][0], hit))
                    elif n <= total:
                        for idx in range(total - n + 1):
                            hit = lookup_word("cs", " ".join(tok_cs[idx:idx + n]))
                            if hit is not None:
                                raw_hits.append((tokens[idx][0], hit))
                            hit = lookup_word("ci", " ".join(tok_ci[idx:idx + n]))
                            if hit is not None:
                                raw_hits.append((tokens[idx][0], hit))
        if self.anchors and self.raw:
            folded = text.lower()
            lookup_raw = self._lookup_raw
            for first, fold, word, kind, lengths in self.anchors:
                source = folded if fold else text
                src_len = len(source)
                pos = source.find(first)
                while pos != -1:
                    if not (word and pos and _is_ascii_alnum(source[pos - 1])):
                        for length in lengths:
                            end = pos + length
                            if word and end < src_len and _is_ascii_alnum(source[end]):
                                continue
                            hit = lookup_raw(kind, source[pos:end])
                            if hit is not None:
                                raw_hits.append((pos, hit))
                    pos = source.find(first, pos + 1)
        if self._any_secret.search(text) is not None:
            for name, pattern in self.secrets:
                for found in pattern.finditer(text):
                    raw_hits.append((found.start(), name))
        if not raw_hits:
            return []
        starts = [0]
        nl = text.find("\n")
        while nl != -1:
            starts.append(nl + 1)
            nl = text.find("\n", nl + 1)
        return sorted({(bisect_right(starts, offset), term) for offset, term in raw_hits})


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
    runs = [found.group(0).decode("latin-1") for found in BINARY_LATIN1.finditer(body)]
    runs += [found.group(0).decode("utf-16-le") for found in BINARY_UTF16LE.finditer(body)]
    runs += [found.group(0).decode("utf-16-be") for found in BINARY_UTF16BE.finditer(body)]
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


def _init_worker(document: dict) -> None:
    global _WORKER_TERMS
    _WORKER_TERMS = Terms(document)


def _scan_items(terms: Terms, batch: list[tuple[str, bytes]]) -> list[str]:
    found: list[str] = []
    for path, body in batch:
        path_hits = terms.scan(path)
        if path_hits:
            found += report(f"{path} (path)", [(0, term) for _, term in path_hits])
        body_hits = terms.scan(decode(body))
        if body_hits:
            found += report(path, body_hits)
    return found


def _scan_batch(batch: list[tuple[str, bytes]]) -> list[str]:
    terms = _WORKER_TERMS
    assert terms is not None
    return _scan_items(terms, batch)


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
        document = json.loads(Path(terms_path).read_text(encoding="utf-8"))
        terms = Terms(document)
        problems = []
        if args.command == "text":
            problems += report("text", terms.scan(sys.stdin.read()))
        else:
            if args.command == "changed":
                listing = git(args.root, "diff", "--no-renames", "--diff-filter=d", "--name-only", "-z", f"{args.base}...{args.rev}")
            else:
                listing = git(args.root, "ls-tree", "-r", "-z", "--name-only", "--full-tree", args.rev)
            paths = sorted(path.decode("utf-8", "surrogateescape") for path in listing.split(b"\0") if path)
            items = list(blobs(args.root, args.rev, paths).items())
            workers = min(os.cpu_count() or 1, 8)
            if len(items) >= 64 and workers > 1:
                chunks: list[list[tuple[str, bytes]]] = [[] for _ in range(workers)]
                sizes = [0] * workers
                # Balance by bytes because a few large fixtures dominate scanning.
                for item in sorted(items, key=lambda item: len(item[1]), reverse=True):
                    idx = sizes.index(min(sizes))
                    chunks[idx].append(item)
                    sizes[idx] += len(item[1])
                with ProcessPoolExecutor(max_workers=workers, initializer=_init_worker, initargs=(document,)) as pool:
                    for batch_problems in pool.map(_scan_batch, chunks):
                        problems += batch_problems
            else:
                problems += _scan_items(terms, items)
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
