# Exact prebuilt Linux web tools

Norn Studio pins `expo/exact` at `bd65cc14719c60eec5823098dd8f2d532248ff55`.
On Linux `x86_64` hosts without local Cargo, download the pinned web tool set
from release
[`exact-tools-bd65cc14`](https://github.com/Norn-cloud/norn-oss/releases/tag/exact-tools-bd65cc14)
and install it into `$HOME/.cache/exact/tools/x86_64-unknown-linux-gnu/`.
Studio's CI jobs install from the same release.

The manual workflow `.github/workflows/exact-tools.yml` builds the tool set for
a new pin. Studio checks and builds do
not dispatch CI or invoke Cargo when `EXACT_STUDIO_PREBUILT_ONLY=1` is set.

## Prerequisites

- Linux `x86_64` with `glibc` 2.39 or newer (`contract` requires `GLIBC_2.39`,
  `exact-web-js` requires `GLIBC_2.35`, and `exact-filesystem` requires
  `GLIBC_2.34`).
- Python 3.10 or newer.
- Bun `1.4.2` is pinned for the workflow runner, and local Bun `1.4.5` is smoke tested.
- Git and the GitHub CLI (`gh`).
- A current native `norn` CLI on `PATH` for Studio preview packaging.

## Release layout

The release holds the unchanged files from workflow run
[50627707275](https://github.com/Norn-cloud/norn-oss/actions/runs/50627707275),
plus `SHA256SUMS`. Release files do not expire.

- `exact-tools.tar.gz` contains a flat 8-file archive with `manifest.json` and
  the seven products (`contract`, `exact-web-js`, `exact-filesystem`,
  `markdown.wasm`, `motion.wasm`, `markup-editor.wasm`, `textflow.wasm`).
- `LICENSE`, `NOTICE`, and `LICENSE-material-symbols` sit beside
  `exact-tools.tar.gz` outside the inner archive. Keep all three notice files
  alongside any stored copy of the bundle.

## 1. Download the release and keep the notices

```sh
bundle_dir="$HOME/.local/share/norn/exact-tools-bd65cc14"
gh release download exact-tools-bd65cc14 --repo Norn-cloud/norn-oss \
  --dir "$bundle_dir" --skip-existing
export ARCHIVE_SHA256=ed84ae5da583aa03aec18e6589843a068ebaf422ec1df341e0b7505f76846527
```

## 2. Publish tools for a new pin

Skip this step unless the Exact pin changes. Make every change on one branch, so
`main` never names tools that are not published.

1. On the branch, set the new revision in:
   - `EXACT_REV` and `EXACT_REV_SHORT`, and the uploaded artifact's name, in
     `.github/workflows/exact-tools.yml`
   - `revision` in `apps/studio/scripts/exact-studio.sh`
   - `PINNED_COMMIT` in `scripts/tools/install-exact.py`
   - the SDK checkout commit in `.github/workflows/ci.yml` and
     `.github/workflows/studio-sweep.yml`
   - `apps/studio/ui-runtime.json`, by running
     `bun scripts/studio-ui-runtime.ts EXACT_CHECKOUT` in `apps/studio`
   - this page and the Exact link in `apps/studio/README.md`
2. Push the branch and build the tools from it.

   ```sh
   gh workflow run exact-tools.yml --repo Norn-cloud/norn-oss --ref <branch>
   ```

3. Read `ARCHIVE_SHA256` from the run's step summary. Each run can produce a
   different value for the same pin. Download the run's artifact, which expires
   after 90 days, and check the archive against that value.
4. Publish the artifact's files, with a `SHA256SUMS` file, as release
   `exact-tools-<short revision>` with `--prerelease --latest=false`.
5. On the same branch, update the release name and SHA-256 in `ci.yml`,
   `studio-sweep.yml` and this page. Merge everything together once CI passes.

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

Install `exact-tools.tar.gz` with the `ARCHIVE_SHA256` value from step 1.

```sh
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
