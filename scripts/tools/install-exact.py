import argparse
import gzip
import hashlib
import hmac
import io
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import zlib
from pathlib import Path

TRIPLE = "x86_64-unknown-linux-gnu"
PINNED_COMMIT = "bd65cc14719c60eec5823098dd8f2d532248ff55"
EXECUTABLES = ("contract", "exact-web-js", "exact-filesystem")
PRODUCTS = EXECUTABLES + ("markdown.wasm", "motion.wasm", "markup-editor.wasm", "textflow.wasm")
EXPECTED = ("manifest.json",) + PRODUCTS
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")
CHUNK = 65536
MAX_MEMBERS = 16
MAX_MANIFEST = 32 * 1024 * 1024
MAX_PRODUCT = 512 * 1024 * 1024
ARCHIVE_ERRORS = (tarfile.TarError, EOFError, zlib.error, gzip.BadGzipFile)
GIT_REPO_VARS = {
    "GIT_DIR", "GIT_WORK_TREE", "GIT_IMPLICIT_WORK_TREE", "GIT_COMMON_DIR", "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_GRAFT_FILE",
    "GIT_SHALLOW_FILE", "GIT_NAMESPACE", "GIT_PREFIX", "GIT_SUPER_PREFIX", "GIT_CEILING_DIRECTORIES",
}
BUN_VERIFY_SCRIPT = """
import { pathToFileURL } from "node:url";
const [checkout, home, target, setDir, productsJson] = process.argv.slice(1);
const fail = (msg) => { console.error(msg); process.exit(1); };
const { fromSet, setMetadata } = await import(pathToFileURL(`${checkout}/scripts/tools.mjs`).href);
const env = { HOME: home, CARGO_TARGET_DIR: target, EXACT_TOOLS_ORIGIN: "none" };
for (const name of JSON.parse(productsJson)) {
  const match = fromSet(name, "built", env, { requireVerifiedBuild: true, rehash: true });
  if (!match || match.set.dir !== setDir) fail(`SDK input check failed for ${name}`);
  if (name === "exact-web-js") {
    const recorded = match.set.manifest?.metadata;
    if (!Array.isArray(recorded?.inputs) || recorded.inputs.length === 0) {
      fail("SDK metadata inputs check failed");
    }
    const meta = setMetadata(match.set, checkout);
    if (!meta || !Array.isArray(meta.packages) || meta.packages.length === 0) {
      fail("SDK metadata check failed");
    }
  }
}
"""


class InstallError(Exception):
    pass


def normalize_home(home: str | Path) -> Path:
    raw = os.fspath(home)
    if not raw or "\x00" in raw or not os.path.isabs(raw):
        raise InstallError("HOME must be set to an absolute path")
    norm = os.path.normpath(raw)
    if norm.startswith("//") and not norm.startswith("///"):
        norm = norm[1:]
    return Path(norm)


def sha256_stream(stream) -> tuple[str, int]:
    h, n = hashlib.sha256(), 0
    while chunk := stream.read(CHUNK):
        h.update(chunk)
        n += len(chunk)
    return h.hexdigest(), n


def mode_for(name: str) -> int:
    return 0o755 if name in EXECUTABLES else 0o644


def fsync_dir(path: Path) -> None:
    try:
        fd = os.open(path, os.O_RDONLY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)
    except OSError as exc:
        raise InstallError(f"cannot sync directory {path}: {exc}") from exc


def inspect_members(tf: tarfile.TarFile) -> dict[str, tarfile.TarInfo]:
    seen_root, by_name, count = False, {}, 0
    while True:
        try:
            m = tf.next()
        except ARCHIVE_ERRORS as exc:
            raise InstallError(f"corrupt tar.gz archive: {exc}") from exc
        if m is None:
            break
        count += 1
        if count > MAX_MEMBERS:
            raise InstallError(f"archive has too many members (>{MAX_MEMBERS})")
        raw = m.name
        if "\x00" in raw or "\\" in raw:
            raise InstallError(f"unsafe archive member name {raw!r}")
        if m.isdir():
            if raw not in (".", "./") or seen_root or m.linkname or (m.mode & 0o7002):
                raise InstallError(f"unexpected directory member {raw!r}")
            seen_root = True
            continue
        if m.type not in (tarfile.REGTYPE, tarfile.AREGTYPE) or m.linkname:
            raise InstallError(f"non-regular archive member {raw!r}")
        rel = raw[2:] if raw.startswith("./") else raw
        if "/" in rel or rel not in EXPECTED:
            raise InstallError(f"unexpected archive member {raw!r}")
        if rel in by_name:
            raise InstallError(f"duplicate archive member {rel!r}")
        limit = MAX_MANIFEST if rel == "manifest.json" else MAX_PRODUCT
        if m.size < 0 or m.size > limit:
            raise InstallError(f"invalid member size for {rel!r}: {m.size}")
        if m.mode & 0o7002:
            raise InstallError(f"unsafe mode on {rel!r}: {oct(m.mode)}")
        req = 0o500 if rel in EXECUTABLES else 0o400
        if (m.mode & req) != req:
            raise InstallError(f"missing required mode bits on {rel!r}: {oct(m.mode)}")
        by_name[rel] = m
    missing = [n for n in EXPECTED if n not in by_name]
    if missing:
        raise InstallError(f"archive missing required files: {', '.join(missing)}")
    return by_name


def validate_metadata(metadata: object) -> None:
    if not isinstance(metadata, dict):
        raise InstallError("manifest products/metadata incomplete")
    inputs = metadata.get("inputs")
    record = metadata.get("record")
    if not isinstance(inputs, list) or len(inputs) == 0:
        raise InstallError("manifest metadata inputs must be non-empty")
    for entry in inputs:
        if (
            not isinstance(entry, list) or len(entry) != 2
            or not isinstance(entry[0], str) or not entry[0]
            or not isinstance(entry[1], str) or not SHA256_RE.fullmatch(entry[1])
        ):
            raise InstallError("invalid manifest metadata input entry")
    if not isinstance(record, dict) or not isinstance(record.get("packages"), list) or len(record["packages"]) == 0:
        raise InstallError("manifest metadata packages must be non-empty")


def parse_manifest(raw: bytes, members: dict[str, tarfile.TarInfo]) -> dict[str, object]:
    if raw.startswith(b"\xef\xbb\xbf"):
        raise InstallError("manifest.json starts with a UTF-8 BOM")

    def no_dups(pairs: list[tuple[str, object]]) -> dict[str, object]:
        out: dict[str, object] = {}
        for k, v in pairs:
            if k in out:
                raise InstallError(f"manifest.json repeats key {k!r}")
            out[k] = v
        return out

    try:
        doc = json.loads(raw.decode("utf-8"), object_pairs_hook=no_dups)
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise InstallError(f"invalid manifest.json: {exc}") from exc
    if not isinstance(doc, dict):
        raise InstallError("manifest.json root must be an object")
    if isinstance(doc.get("version"), bool) or doc.get("version") != 1 or doc.get("triple") != TRIPLE:
        raise InstallError(f"manifest version/triple mismatch: {doc.get('version')!r} / {doc.get('triple')!r}")
    if doc.get("commit") != PINNED_COMMIT:
        raise InstallError(f"manifest commit {doc.get('commit')!r} != {PINNED_COMMIT}")
    if doc.get("source") != "built" or doc.get("verifiedBuild") is not True:
        raise InstallError("manifest must declare source='built' and verifiedBuild=true")
    products = doc.get("products")
    if not isinstance(products, dict) or set(products) != set(PRODUCTS):
        raise InstallError("manifest products/metadata incomplete")
    validate_metadata(doc.get("metadata"))
    for name, prod in products.items():
        if (
            not isinstance(prod, dict) or prod.get("file") != name or prod.get("target") != TRIPLE
            or isinstance(prod.get("size"), bool) or not isinstance(prod.get("size"), int)
            or prod["size"] < 1 or members[name].size != prod["size"]
            or not isinstance(prod.get("sha256"), str) or not SHA256_RE.fullmatch(prod["sha256"])
        ):
            raise InstallError(f"invalid manifest entry for {name!r}")
    return doc


def write_bounded(path: Path, mode: int, reader, expected_size: int) -> str:
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0)
    h, written = hashlib.sha256(), 0
    try:
        fd = os.open(path, flags, mode)
    except OSError as exc:
        raise InstallError(f"cannot create staged file {path}: {exc}") from exc
    with os.fdopen(fd, "wb") as out:
        while True:
            try:
                chunk = reader.read(CHUNK)
            except ARCHIVE_ERRORS as exc:
                raise InstallError(f"corrupt tar.gz archive: {exc}") from exc
            except OSError as exc:
                raise InstallError(f"cannot read archive member {path.name!r}: {exc}") from exc
            if not chunk:
                break
            written += len(chunk)
            if written > expected_size:
                raise InstallError(f"member {path.name!r} exceeded declared size {expected_size}")
            try:
                out.write(chunk)
            except OSError as exc:
                raise InstallError(f"cannot write staged file {path}: {exc}") from exc
            h.update(chunk)
        try:
            out.flush()
            os.fsync(out.fileno())
        except OSError as exc:
            raise InstallError(f"cannot sync staged file {path}: {exc}") from exc
    if written != expected_size:
        raise InstallError(f"member {path.name!r} size {written} != {expected_size}")
    try:
        os.chmod(path, mode)
    except OSError as exc:
        raise InstallError(f"cannot set mode on staged file {path}: {exc}") from exc
    return h.hexdigest()


def same_installed(dest: Path, manifest_bytes: bytes, products: dict[str, object]) -> bool:
    try:
        if not stat.S_ISDIR(os.lstat(dest).st_mode) or set(os.listdir(dest)) != set(EXPECTED):
            return False
        mstat = os.lstat(dest / "manifest.json")
        if not stat.S_ISREG(mstat.st_mode) or stat.S_IMODE(mstat.st_mode) != 0o644:
            return False
        if (dest / "manifest.json").read_bytes() != manifest_bytes:
            return False
        for name, prod in products.items():
            p, st = dest / name, os.lstat(dest / name)
            if not stat.S_ISREG(st.st_mode) or stat.S_IMODE(st.st_mode) != mode_for(name) or st.st_size != prod["size"]:
                return False
            with p.open("rb") as fh:
                digest, size = sha256_stream(fh)
            if size != prod["size"] or not hmac.compare_digest(digest, prod["sha256"]):
                return False
    except OSError:
        return False
    return True


def verify_checkout(checkout: Path) -> None:
    try:
        valid = checkout.is_dir() and (checkout / "scripts/tools.mjs").is_file()
    except OSError as exc:
        raise InstallError(f"cannot inspect checkout {checkout}: {exc}") from exc
    if not valid:
        raise InstallError(f"invalid expo/exact checkout: {checkout}")
    git_env = {k: v for k, v in os.environ.items() if k.upper() not in GIT_REPO_VARS}
    try:
        head = subprocess.run(
            ["git", "-C", str(checkout), "rev-parse", "HEAD"],
            capture_output=True, text=True, env=git_env, check=False,
        )
    except OSError as exc:
        raise InstallError(f"cannot run git for checkout {checkout}: {exc}") from exc
    if head.returncode != 0 or head.stdout.strip().lower() != PINNED_COMMIT:
        raise InstallError(f"checkout HEAD must equal {PINNED_COMMIT}")


def read_manifest(tf: tarfile.TarFile, members: dict[str, tarfile.TarInfo]) -> tuple[bytes, dict[str, object]]:
    try:
        mf = tf.extractfile(members["manifest.json"])
        if mf is None:
            raise InstallError("cannot read manifest.json")
        with mf:
            manifest_bytes = mf.read(MAX_MANIFEST + 1)
    except ARCHIVE_ERRORS as exc:
        raise InstallError(f"corrupt tar.gz archive: {exc}") from exc
    except OSError as exc:
        raise InstallError(f"cannot read manifest.json from archive: {exc}") from exc
    if len(manifest_bytes) != members["manifest.json"].size:
        raise InstallError("manifest.json size mismatch")
    return manifest_bytes, parse_manifest(manifest_bytes, members)


def stage_products(
    tf: tarfile.TarFile,
    members: dict[str, tarfile.TarInfo],
    manifest_bytes: bytes,
    products: dict[str, object],
    staged_set: Path,
) -> None:
    try:
        staged_set.mkdir(parents=True)
        os.chmod(staged_set, 0o755)
    except OSError as exc:
        raise InstallError(f"cannot prepare staging directory {staged_set}: {exc}") from exc
    for name, prod in products.items():
        try:
            pf = tf.extractfile(members[name])
        except ARCHIVE_ERRORS as exc:
            raise InstallError(f"corrupt tar.gz archive: {exc}") from exc
        except OSError as exc:
            raise InstallError(f"cannot read archive member {name!r}: {exc}") from exc
        if pf is None:
            raise InstallError(f"cannot read {name!r}")
        with pf:
            digest = write_bounded(staged_set / name, mode_for(name), pf, prod["size"])
        if not hmac.compare_digest(digest, prod["sha256"]):
            raise InstallError(f"product {name!r} sha256 {digest} != {prod['sha256']}")
    write_bounded(staged_set / "manifest.json", 0o644, io.BytesIO(manifest_bytes), len(manifest_bytes))
    fsync_dir(staged_set)


def verify_sdk(bun: str, checkout: Path, probe_home: Path, staged_set: Path) -> None:
    try:
        sdk = subprocess.run(
            [
                bun, "--no-env-file", "--no-install", "-e", BUN_VERIFY_SCRIPT,
                str(checkout), str(probe_home), str(probe_home / "target"),
                str(staged_set), json.dumps(PRODUCTS),
            ],
            cwd=str(checkout),
            env={"HOME": str(probe_home), "EXACT_TOOLS_ORIGIN": "none"},
            capture_output=True, text=True, check=False,
        )
    except OSError as exc:
        raise InstallError(f"cannot run bun for SDK verification: {exc}") from exc
    if sdk.returncode != 0:
        msg = (sdk.stderr or sdk.stdout).strip().splitlines()[:1] or ["unknown error"]
        raise InstallError(f"SDK verification failed: {msg[0]}")


def commit_staged_set(
    staged_set: Path,
    dest: Path,
    cache_root: Path,
    manifest_bytes: bytes,
    products: dict[str, object],
) -> tuple[str, Path]:
    if dest.is_dir():
        if same_installed(dest, manifest_bytes, products):
            return "already-installed", dest
        raise InstallError(f"existing destination differs or is incomplete: {dest}")
    try:
        os.rename(staged_set, dest)
        fsync_dir(cache_root)
        return "installed", dest
    except OSError as exc:
        if not dest.is_symlink() and dest.is_dir() and same_installed(dest, manifest_bytes, products):
            return "already-installed", dest
        raise InstallError(f"destination conflict at {dest}: {exc}") from exc


def install_from_tar(
    tf: tarfile.TarFile,
    actual_sha: str,
    checkout: Path,
    home: Path,
    bun: str,
) -> tuple[str, Path]:
    members = inspect_members(tf)
    manifest_bytes, manifest = read_manifest(tf, members)
    set_id = actual_sha[:24]
    cache_root = home / ".cache/exact/tools" / TRIPLE
    dest = cache_root / set_id
    try:
        if dest.is_symlink():
            raise InstallError(f"refusing symlink destination {dest}")
        if dest.exists() and not dest.is_dir():
            raise InstallError(f"refusing non-directory destination {dest}")
        cache_root.mkdir(parents=True, exist_ok=True)
        probe_home = Path(tempfile.mkdtemp(prefix=f".stage-{set_id}.", dir=cache_root))
    except InstallError:
        raise
    except OSError as exc:
        raise InstallError(f"cannot prepare cache path {cache_root}: {exc}") from exc
    try:
        staged_set = probe_home / ".cache/exact/tools" / TRIPLE / set_id
        products = manifest["products"]
        stage_products(tf, members, manifest_bytes, products, staged_set)
        verify_sdk(bun, checkout, probe_home, staged_set)
        return commit_staged_set(staged_set, dest, cache_root, manifest_bytes, products)
    finally:
        shutil.rmtree(probe_home, ignore_errors=True)


def install_archive(archive_path: Path, expected_sha: str, checkout: Path, home: Path) -> tuple[str, Path]:
    norm_home = normalize_home(home)
    verify_checkout(checkout)
    try:
        if not archive_path.is_file():
            raise InstallError(f"archive not found: {archive_path}")
    except OSError as exc:
        raise InstallError(f"cannot inspect archive path {archive_path}: {exc}") from exc
    bun = shutil.which("bun")
    if not bun:
        raise InstallError("bun is required to verify SDK inputs")
    try:
        fh = archive_path.open("rb")
    except OSError as exc:
        raise InstallError(f"cannot open archive {archive_path}: {exc}") from exc
    with fh:
        try:
            actual_sha, _ = sha256_stream(fh)
            if not hmac.compare_digest(actual_sha, expected_sha):
                raise InstallError(f"archive sha256 {actual_sha} != expected {expected_sha}")
            fh.seek(0)
        except InstallError:
            raise
        except OSError as exc:
            raise InstallError(f"cannot read archive {archive_path}: {exc}") from exc
        try:
            tf = tarfile.open(fileobj=fh, mode="r:gz")
        except ARCHIVE_ERRORS as exc:
            raise InstallError(f"corrupt tar.gz archive: {exc}") from exc
        except OSError as exc:
            raise InstallError(f"cannot read archive {archive_path}: {exc}") from exc
        with tf:
            return install_from_tar(tf, actual_sha, checkout, norm_home, bun)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="install-exact.py")
    parser.add_argument("--archive", required=True)
    parser.add_argument("--sha256", required=True)
    parser.add_argument("--checkout", required=True)
    parser.add_argument("--home", default=None)
    args = parser.parse_args(argv)
    try:
        sha = args.sha256.strip().lower()
        if not SHA256_RE.fullmatch(sha):
            raise InstallError(f"invalid sha256: {args.sha256!r}")
        raw_home = args.home if args.home is not None else os.environ.get("HOME", "")
        norm_home = normalize_home(raw_home)
        status, dest = install_archive(Path(args.archive), sha, Path(args.checkout).resolve(), norm_home)
    except InstallError as exc:
        print(f"exact-tools: {exc}", file=sys.stderr)
        return 1
    print(f"exact-tools: {status} {PINNED_COMMIT[:12]} ({TRIPLE}) -> {dest}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
