# Install

Nothing is on npm, PyPI or crates.io yet. Prebuilt archives for the Rust `norn`,
the checker WASM, the local dev host, `@norn/sdk`, and the Python client attach
to each `drop-*` release, or you can build from a checkout of this repository.

## Which CLI (`norn` vs `norn-ts`)

Two distinct CLIs ship in this repository:

| | `norn` (native Rust binary) | `norn-ts` (TypeScript project & SDK CLI) |
|---|---|---|
| Source | `crates/norn-cli` | `tools/norn-ts` (`src/cli.ts`) |
| Run it as | `$XDG_CACHE_HOME/norn/runtime/bin/norn`, `target/release/norn`, or `cargo run -p norn-cli --` | `bun tools/norn-ts/src/cli.ts`, or `bunx norn-ts` inside a project made by `norn-ts init` |
| Commands | Authoring: `check` (`--source`/`--artifacts`), `compile` (`--client-out`), `fmt`, `profile`, `question`, `dashboard`, `i18n`. Verify/explain: `verify`, `explain`, `completeness`, `test` (`--explore`). Cells/packs: `dev`, `serve`, `perform`, `apply`, `pack`, `add`, `cell`. Agent/compute: `mcp` (`--explore`), `mount`, `remote`, `capabilities`, `eval`, `optimize`, `source`, `analyze`, `science`, `resolve`, `intake`, `worker`, `openapi`, `source-digest`, `version` | `setup`, `init`, `codegen --ts`, `seed`, `plan`, `apply`, plus TS-wrapped `dev`, `fmt`, `check`, `compile`, `profile`, `question`, `dashboard`, `explain` |
| Use it to | compile (`@norn/authoring` & `/v2` typed Core), check, test, explore, explain, verify, manage locked packs, serve MCP/nornfs, and run local or self-hosted cells natively | fetch prebuilt runtime binaries, scaffold projects, generate `@norn/sdk` types, seed/load exports, and run the `norn-dev-host` wrapper |

Authoring references: [authoring handbook](docs/authoring/agent-handbook.md), [`@norn/authoring/v2` typed Core API](tools/norn-ts/src/v2/index.ts), [v2 guide](crates/norn-authoring/README.md), and [`@norn/authoring` declarations](tools/norn-ts/profile/norn-authoring.d.ts).

## Fastest setup from a checkout (`norn-ts setup`)

`norn-ts setup` downloads and SHA-256 verifies the prebuilt checker WASM, dev host, and Rust
`norn` from a GitHub release into `$XDG_CACHE_HOME/norn/runtime/`, so you do not need
a local Rust toolchain just to author and run definitions:

```sh
git clone https://github.com/Norn-cloud/norn-oss && cd norn-oss
(cd tools/norn-ts && bun install --frozen-lockfile && bun src/cli.ts setup)
```

Or run `bun scripts/dev/fetch-local-runtime.ts` from the repo root.
When `NORN_CHECKER_WASM_PKG` and `NORN_DEV_HOST_BIN` are unset, `norn-ts` uses that cache automatically.

## From source

Prerequisites: Rust 1.100.0 with `wasm32-unknown-unknown`, `wasm-bindgen-cli` 0.2.129, Bun 1.4.5,
Node with `npx` (the checker build runs binaryen's `wasm-opt`; set `NORN_WASM_OPT=0` to skip), and
`sha256sum` (macOS: `brew install coreutils`). Paths follow `CARGO_TARGET_DIR` when set.

```sh
git clone https://github.com/Norn-cloud/norn-oss && cd norn-oss
rustup target add wasm32-unknown-unknown
cargo install --locked wasm-bindgen-cli --version 0.2.129

# checker WASM for norn-ts
bun crates/norn-checker-wasm/scripts/build-pkg.ts
TARGET="$(cd "${CARGO_TARGET_DIR:-target}" && pwd)"
export NORN_CHECKER_WASM_PKG="$TARGET/norn-checker-wasm/pkg"

# native `norn` CLI and local `norn-dev-host` for `norn-ts dev`
cargo build --locked --release -p norn-cli
cargo build --locked --release -p norn-cell-do --bin norn-dev-host
export NORN_DEV_HOST_BIN="$TARGET/release/norn-dev-host"

# TypeScript `norn-ts` CLI
(cd tools/norn-ts && bun install --frozen-lockfile)
```

Install only the native `norn` binary from a tag:
`cargo install --locked --git https://github.com/Norn-cloud/norn-oss --tag TAG norn-cli`.

## From a release (`cli-<sha>` and `drop-*`)

Every `main` push publishes a `cli-<sha>` release on GitHub containing `norn-linux-x86_64.tar.gz`, `norn-registry.tar.gz`, and `SHA256SUMS` ([`.github/workflows/release.yml`](.github/workflows/release.yml)). Tagged `drop-*` releases also attach `norn-dev-host`, checker WASM, `@norn/sdk`, Python client, `install.sh`, and `SHA256SUMS`.

```sh
TAG=drop-29
# native `norn` (Linux or macOS, x64 or arm64) into ~/.local/bin
curl -fsSL https://github.com/Norn-cloud/norn-oss/releases/download/$TAG/install.sh | NORN_VERSION=$TAG sh
# Python client (generated from OpenAPI)
uv add https://github.com/Norn-cloud/norn-oss/releases/download/$TAG/norn_client-0.0.29-py3-none-any.whl
# TypeScript SDK (erasable TS source)
npm i https://github.com/Norn-cloud/norn-oss/releases/download/$TAG/norn-sdk-0.0.29.tgz
```

`install.sh` verifies archives against `SHA256SUMS` (integrity check, not a signature). macOS binaries are cross-built on Linux and experimental.

# Check a typed definition

Native `norn` compiles and checks both `@norn/authoring/v2` (typed Core / `norn-core/1`) and `@norn/authoring` sources in-process without running user code:

```sh
NORN="${CARGO_TARGET_DIR:-target}/release/norn"
"$NORN" check --source tools/norn-ts/fixtures/quickstart/task.ts --org example --env local
# typed Core v2 module + generated typed client
"$NORN" check --source fixtures/authoring_v2/commerce/commerce.ts --org example --env local --foundation
"$NORN" compile fixtures/authoring_v2/commerce/commerce.ts --org example --env local --out /tmp/commerce.json --client-out /tmp/commerce.client.ts
```

The [Task](tools/norn-ts/fixtures/quickstart/task.ts) source defines an identity and two text properties; add `--json` for the lossless checker report with its canonical receipt and SHA-256. For native-vs-WASM receipt parity, see the [runnable parity guide](docs/authoring/runnable/README.md).

For embedded execution, use `norn-cell::SqliteCell` via `norn-kernel::CellHost` ([cell host tests](crates/norn-cell/tests/cell_host.rs)). Run workspace core checks with `moon run scripts:core`.

# Pack workflows and local cells

Use `--foundation` (or `--base std`) on `norn check`, `norn test`, `norn explain`, `norn dev`, and `norn serve` to load all canonical foundation packs plus `privacy` markings. Copy and merge upstream packs in a `norn.json` project with `norn add <pack> --from <repo>` and `norn pack diff|update <pack>` (see [registry](registry/README.md) and [packs](packs/README.md)).

For local execution:
- Native `norn dev --source <path> --org <org> --env <env> [--foundation]` runs a loopback HTTP cell (auth via `NORN_DEV_TOKEN` or ephemeral token); `norn serve` adds durable WAL storage, probes, and operator auth.
- `norn-ts init --template three-systems` + `norn-ts dev` serves the hosted product packs (canon, ERPNext, Shopify, Odoo, sources, Arabic locale) with synthetic exports through `norn-dev-host`:

```sh
# Requires cached runtime (`norn-ts setup`) or NORN_DEV_HOST_BIN from "From source" above.
bun tools/norn-ts/src/cli.ts init /tmp/packs --template three-systems
cd /tmp/packs && bunx norn-ts dev --load data/erpnext.json --load data/shopify.json --load data/odoo.json
```

Each `--load` export replays `snapshot` then `incremental` rows through admitted mappings with source-row lineage (refusals or quarantined rows exit 3). While running, `POST /v1/observations:load` accepts further slices (<=100 rows, <=8 page commits). `norn-ts dev` writes two local principal tokens: actor (`.norn/dev.token`) and reviewer (`.norn/dev.reviewer.token`) for approval gates against hosted roles (`viewer`, `member`, `admin`, `owner`). Action `access` policies apply to both principals as on a hosted cell. See the [authoring handbook](docs/authoring/agent-handbook.md).
