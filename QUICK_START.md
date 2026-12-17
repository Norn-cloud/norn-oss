# Install

Nothing is on npm, PyPI or crates.io yet. Install the Rust `norn` CLI from a
release or build it from this repository. TypeScript authoring and generated
SDK types are available from the source checkout.

## Which CLI (`norn` vs `norn-ts`)

Two distinct CLIs ship in this repository:

| | `norn` (native Rust CLI) | `norn-ts` (TypeScript SDK codegen) |
|---|---|---|
| Source | `crates/norn-cli` | `tools/norn-ts` (`src/cli.ts`) |
| Run it as | `target/release/norn`, `cargo run -p norn-cli --`, or an installed release | `bun tools/norn-ts/src/cli.ts codegen --ts <artifacts>` |
| Commands | Authoring: `check`, `compile`, `fmt`, `profile`, `question`, `dashboard`, `i18n`. Verify/explain: `verify`, `explain`, `completeness`, `test`. Cells/packs: `dev`, `serve`, `perform`, `apply`, `pack`, `add`, `cell`. Agent/compute: `mcp`, `mount`, `remote`, `capabilities`, `eval`, `optimize`, `source`, `analyze`, `science`, `resolve`, `intake`, `worker`, `openapi`, `source-digest`, `version` | `codegen --ts`, `--version`, `--help` |
| Use it to | compile (`@norn/authoring/v2` typed Core: `RuleIR v3`, `ActionContract v2`, `EntityIR v2`), check, test, explain, manage packs, and run local or self-hosted cells | generate deterministic TypeScript SDK declarations from admitted artifacts |

Authoring references: [authoring handbook](docs/authoring/agent-handbook.md), [`@norn/authoring/v2` typed Core API](tools/norn-ts/src/v2/index.ts), and [v2 guide](crates/norn-authoring/README.md).

## From source

Use the Rust toolchain pinned by the repository and build the native CLI:

```sh
git clone https://github.com/Norn-cloud/norn-oss && cd norn-oss
cargo build --locked --release -p norn-cli
```

The binary is at `target/release/norn` (or under `CARGO_TARGET_DIR`). You can
also install a tagged CLI with
`cargo install --locked --git https://github.com/Norn-cloud/norn-oss --tag TAG norn-cli`.

For TypeScript SDK declarations, install Bun dependencies in `tools/norn-ts`
and run its `codegen` command.

## From a release (`cli-<sha>` and `drop-*`)

Every `main` push publishes a `cli-<sha>` release on GitHub containing the native CLI archive, registry archive, and `SHA256SUMS` ([`.github/workflows/release.yml`](.github/workflows/release.yml)). Tagged `drop-*` releases publish the supported CLI and SDK artifacts.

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

Native `norn` compiles and checks `@norn/authoring/v2` (typed Core / `norn-core/1`: `RuleIR v3`, `ActionContract v2`, `EntityIR v2`) in-process without running user code:

```sh
NORN="${CARGO_TARGET_DIR:-target}/release/norn"
"$NORN" check --source fixtures/authoring_v2/commerce/commerce.ts --org example --env local --foundation
"$NORN" compile fixtures/authoring_v2/commerce/commerce.ts --org example --env local --out /tmp/commerce.json --client-out /tmp/commerce.client.ts
```

Add `--json` for the lossless checker report with its canonical receipt SHA-256. See [commerce.ts](fixtures/authoring_v2/commerce/commerce.ts), [accepted.ts](tools/norn-ts/templates/agent-v2/accepted.ts), and the [runnable parity guide](docs/authoring/runnable/README.md).

For embedded execution, use `norn-cell::SqliteCell` via `norn-kernel::CellHost` ([cell host tests](crates/norn-cell/tests/cell_host.rs)). Run workspace CI checks with `RUSTUP_TOOLCHAIN=1.100.0 norn-gate check` (`--no-proofs` / `--no-cargo` to opt out). PR CI runs Verus proofs, Spock specs, and fast deterministic checks; nightly/release runs `insta` snapshots, Hegel PBT, and VOPR/DPOR simulation.

# Pack workflows and local cells

Load foundation packs and `privacy` markings with `--base std` on `norn serve`. The `check`, `test`, `explain` and `dev` commands also accept `--foundation`. In a `norn.json` project, use `norn add <pack> --from <repo>` and `norn pack diff|update <pack>` (see [registry](registry/README.md) and [packs](packs/README.md)).

For local execution:
- Native `norn dev --source <path> --org <org> --env <env> [--foundation]` runs a loopback HTTP cell (auth via `NORN_DEV_TOKEN` or ephemeral token); `norn serve` adds durable WAL storage, probes, and operator auth.
Run an ephemeral loopback cell with `norn dev --source <path> --org <org> --env <env> [--foundation]`. Use `norn serve --source <path> --org <org> --env <env> --data-dir <path>` when the cell needs durable local state, restart recovery, probes, and operator authentication. Use `norn cell plan|apply` against a provisioned hosted cell for governed hosted pack changes. See the [authoring handbook](docs/authoring/agent-handbook.md).
