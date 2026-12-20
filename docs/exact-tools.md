# Exact prebuilt Linux web tools

Norn Studio pins `expo/exact` at `bd65cc14719c60eec5823098dd8f2d532248ff55`.
On Linux `x86_64` hosts without local Cargo, use the manual GitHub Actions
workflow `.github/workflows/exact-tools.yml` on `Norn-cloud/norn-oss` to build
the pinned web tool set and install it into
`$HOME/.cache/exact/tools/x86_64-unknown-linux-gnu/`.

This workflow runs only when dispatched manually. Studio checks and builds do
not dispatch CI or invoke Cargo when `EXACT_STUDIO_PREBUILT_ONLY=1` is set.

## Prerequisites

- Linux `x86_64` with `glibc` 2.39 or newer (`contract` requires `GLIBC_2.39`,
  `exact-web-js` requires `GLIBC_2.35`, and `exact-filesystem` requires
  `GLIBC_2.34`).
- Python 3.10 or newer.
- Bun `1.4.2` is pinned for the workflow runner, and local Bun `1.4.5` is smoke tested.
- Git and the GitHub CLI (`gh`).
- A current native `norn` CLI on `PATH` for Studio preview packaging.

## Artifact layout and retention

The workflow uploads artifact `exact-tools-linux-x86_64-bd65cc14` with a 90-day
retention window. The downloaded ZIP unpacks four files at the bundle root.

- `exact-tools.tar.gz` contains a flat 8-file archive with `manifest.json` and
  the seven products (`contract`, `exact-web-js`, `exact-filesystem`,
  `markdown.wasm`, `motion.wasm`, `markup-editor.wasm`, `textflow.wasm`).
- `LICENSE`, `NOTICE`, and `LICENSE-material-symbols` sit beside
  `exact-tools.tar.gz` outside the inner archive. Keep all three notice files
  alongside any stored copy of the bundle.

Separate workflow runs can produce different `ARCHIVE_SHA256` values for the
same pinned commit. Always use the `ARCHIVE_SHA256` printed by the specific
verified run you downloaded. If the latest successful run is older than 90 days
and its artifact has expired, re-run the manual workflow on `main` to produce a
fresh artifact.

## 1. Reuse a published run or dispatch a new one

List recent runs first. Reuse an existing successful `workflow_dispatch` run on
`main` when its artifact is still within the 90-day retention window.

```sh
gh run list --repo Norn-cloud/norn-oss --workflow exact-tools.yml --limit 5
```

Dispatch a new manual run only if no unexpired successful run is available.

```sh
gh workflow run exact-tools.yml --repo Norn-cloud/norn-oss --ref main
```

Inspect the chosen run to confirm its workflow, `workflow_dispatch` event,
`success` conclusion, and `headSha`, then read `ARCHIVE_SHA256` from that run's
logs or step summary. `ARCHIVE_SHA256` is the SHA-256 digest of the inner
`exact-tools.tar.gz` file inside the bundle, while GitHub's artifact download
metadata reports a separate digest for the outer ZIP wrapper.

```sh
RUN_ID="REPLACE_WITH_RUN_ID"
gh run view "$RUN_ID" --repo Norn-cloud/norn-oss \
  --json workflowName,event,status,conclusion,headBranch,headSha,url
gh run view "$RUN_ID" --repo Norn-cloud/norn-oss --log | grep 'ARCHIVE_SHA256='
```

## 2. Download or reuse the run bundle and keep the notices

Store each run in a run-specific directory that keeps `LICENSE`, `NOTICE`, and
`LICENSE-material-symbols` beside `exact-tools.tar.gz`. Reuse the existing
directory when that run's artifact is already present on disk.

```sh
bundle_dir="$HOME/.local/share/norn/exact-tools-bd65cc14-$RUN_ID"
mkdir -p "$bundle_dir"
if [ ! -f "$bundle_dir/exact-tools.tar.gz" ]; then
  gh run download "$RUN_ID" \
    --repo Norn-cloud/norn-oss \
    --name exact-tools-linux-x86_64-bd65cc14 \
    --dir "$bundle_dir"
fi
ls -la "$bundle_dir"
```

## 3. Prepare the pinned SDK checkout and install the tool set

Check out `expo/exact` at `bd65cc14719c60eec5823098dd8f2d532248ff55` and install
the SDK JavaScript dependencies with a frozen lockfile.

```sh
export EXACT_CHECKOUT="$HOME/.local/share/norn/exact-bd65cc14"
git init -q "$EXACT_CHECKOUT"
git -C "$EXACT_CHECKOUT" fetch --no-tags --depth=1 \
  https://github.com/expo/exact.git bd65cc14719c60eec5823098dd8f2d532248ff55
git -C "$EXACT_CHECKOUT" checkout --detach FETCH_HEAD
(cd "$EXACT_CHECKOUT" && bun install --frozen-lockfile)
```

Install `exact-tools.tar.gz` by passing the inner tar's `ARCHIVE_SHA256` value
from the verified run log to `--sha256`.

```sh
ARCHIVE_SHA256="REPLACE_WITH_64_HEX_ARCHIVE_SHA256"
python3 scripts/tools/install-exact.py \
  --archive "$bundle_dir/exact-tools.tar.gz" \
  --sha256 "$ARCHIVE_SHA256" \
  --checkout "$EXACT_CHECKOUT"
```

The installer verifies the inner tar SHA-256, bounds tar member
enumeration while reading, checks `manifest.json`, non-empty metadata inputs and
packages, and all seven product sizes and digests in a dot-prefixed staging
directory, runs upstream `scripts/tools.mjs` (`fromSet` with `rehash` and
`setMetadata`) without executing archive binaries, and atomically installs into
`$HOME/.cache/exact/tools/x86_64-unknown-linux-gnu/`. Repeat installs of the
same archive are idempotent, existing differing or symlinked destinations fail
closed, and sibling tool sets under `$HOME/.cache/exact/` remain untouched. Pass
`--home /path/to/home` to target an isolated home directory.

## 4. Install Studio dependencies and package the preview

Ensure a current native `norn` CLI is on `PATH`. On a fresh machine, install
the Studio workspace dependencies separately from the SDK checkout, point
`EXACT_PREVIEW_HOME` at an empty directory, and run `pack:preview` with
`EXACT_STUDIO_PREBUILT_ONLY=1`.

```sh
command -v norn
(cd apps/studio && bun install --frozen-lockfile --ignore-scripts)
export EXACT_CHECKOUT="$HOME/.local/share/norn/exact-bd65cc14"
export EXACT_STUDIO_PREBUILT_ONLY=1
export EXACT_PREVIEW_HOME="$(mktemp -d)"
(cd apps/studio && bun run pack:preview)
```

## Offline installer tests

```sh
python3 -B scripts/tools/test_install_exact.py
```
