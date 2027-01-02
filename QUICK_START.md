# Run an app with the installed CLI

From this checkout, try an editable project with a purchase request and independent approval.

```sh
(
  set -e
  cd fixtures/examples/purchase-requests
  norn version --json
  norn fmt --check .
  norn check --source . --foundation --strict-anchoring --forbid-structural-duplicates
  norn test --source . --foundation tests
)
```

The example records a supplier, rejects a currency mismatch, allows only the requester to submit, denies self-approval and accepts an independent manager. The ERPNext snapshot is reference input. The scenario makes no network calls.

For a directory of scenarios, `norn test` checks shared definitions once per matching scope and pack. Each scenario starts with its own records, clock and receipt key. The default runs one cell at a time. Use `--jobs 2` to allow two cells from the same group to run concurrently when there is room for both. Long runs report counts on stderr every five seconds when the output is writable. Use `--progress` to see counts on short runs too. The final `--json` report stays on stdout in input order. `--no-cache` runs every scenario with disk caches disabled. It still shares immutable checks within that invocation. With caching enabled, Norn resolves the current project and its packs before reusing a matching scenario result.

With project-aware releases, `norn check` also works from subdirectories. See the [authoring handbook](docs/authoring/agent-handbook.md) for what it checks and [editable packs](packs/README.md) for installation. Changing a model in an installed runtime needs no application build or CI pipeline.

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
| Commands | `check`, `compile`, `fmt`, `introspect`, `profile`, `question`, `dashboard`, `explain`, `test`, `dev`, `serve`, `perform`, `capabilities`, `mcp`, `cell`, `pack`, `add`, `openapi`, `osi`, `source-digest`, `version` | `codegen --ts`, `--version`, `--help` |
| Use it to | compile (`@norn/authoring/v2` typed Core: `RuleIR v3`, `ActionContract v2`, `EntityIR v2`), check, test, explain, manage packs, and run local or self-hosted cells | generate deterministic TypeScript SDK declarations from admitted artifacts |

Authoring references: [authoring handbook](docs/authoring/agent-handbook.md), [`@norn/authoring/v2` typed Core API](tools/norn-ts/src/v2/index.ts), and [v2 guide](crates/norn-authoring/README.md).

## From source

Use the Rust toolchain pinned by the repository and build the native CLI:

```sh
git clone https://github.com/Norn-cloud/norn-oss && cd norn-oss
cargo build --locked --release -p norn-cli
export PATH="${CARGO_TARGET_DIR:-$PWD/target}/release:$PATH"
```

The binary is at `target/release/norn` (or under `CARGO_TARGET_DIR`). On x86-64
Linux it needs glibc 2.36 or newer to start.

To install a tagged CLI instead, check out the tag and install from inside the
checkout, because the build reads its `.cargo/config.toml`:

```sh
git checkout TAG
cargo install --locked --path crates/norn-cli
```

For TypeScript SDK declarations, install Bun dependencies in `tools/norn-ts`
and run its `codegen` command.

## From a release (`cli-<sha>`)

Scheduled, tagged, and manual [release workflow](.github/workflows/release.yml) runs publish the Linux x86-64 native CLI and registry archives, with `SHA256SUMS`, on GitHub. Pick the latest published `cli-*` tag and verify the checksum before extracting the CLI:

```sh
TAG="$(gh release list -R Norn-cloud/norn-oss --limit 20 --json tagName,isDraft --jq '[.[] | select(.isDraft == false and (.tagName | startswith("cli-")))][0].tagName')"
curl -fsSLO "https://github.com/Norn-cloud/norn-oss/releases/download/$TAG/SHA256SUMS"
curl -fsSLO "https://github.com/Norn-cloud/norn-oss/releases/download/$TAG/norn-linux-x86_64.tar.gz"
grep "  norn-linux-x86_64[.]tar[.]gz$" SHA256SUMS | sha256sum -c -
tar -xzf norn-linux-x86_64.tar.gz norn
install -Dm755 norn "$HOME/.local/bin/norn"
```

The archive is Linux x86-64; other platforms can build from source.

# Check a typed definition

Native `norn` compiles and checks `@norn/authoring/v2` (typed Core / `norn-core/1`: `RuleIR v3`, `ActionContract v2`, `EntityIR v2`) in-process without running user code:

```sh
NORN="${NORN:-norn}"
"$NORN" check --source fixtures/authoring_v2/commerce/commerce.ts --org example --env local --foundation
"$NORN" compile fixtures/authoring_v2/commerce/commerce.ts --org example --env local --out /tmp/commerce.json --client-out /tmp/commerce.client.ts
```

Add `--json` for the lossless checker report with its canonical receipt SHA-256. See [commerce.ts](fixtures/authoring_v2/commerce/commerce.ts), [accepted.ts](tools/norn-ts/templates/agent-v2/accepted.ts), and the [runnable parity guide](docs/authoring/runnable/README.md).

For embedded execution, use `norn-cell::SqliteCell` via `norn-kernel::CellHost` ([cell host tests](crates/norn-cell/tests/cell_host.rs)). Run workspace CI checks with `RUSTUP_TOOLCHAIN=1.100.0 norn-gate check` (`--no-proofs` / `--no-cargo` to opt out). PR CI runs Verus proofs, Spock specs, and fast deterministic checks; nightly/release runs `insta` snapshots, Hegel PBT, and VOPR/DPOR simulation.

# Pack workflows and local cells

Load foundation packs and `privacy` markings with `--base std` on `norn serve`. The `check`, `test`, `explain` and `dev` commands also accept `--foundation`. In an empty directory, `norn add <pack> --init orders --org org_demo --env dev --from <repo> --ref <commit>` creates and checks a scoped project. In a `norn.json` project, use `norn add <pack> --from <repo>` and `norn pack diff|update <pack>` (see [registry](registry/README.md) and [packs](packs/README.md)).

For native V2 actions, `norn serve` returns an opaque `receiptHash`. An authorized retry with the same idempotency key keeps that handle after restart, reopening a post-action SQLite backup, or using `norn cell restore` on that database with a prefix containing the action. Journal exports alone exclude the key. Protect the database and backups because they contain the cell’s receipt key. Upgrading from a host with a process-local key changes existing handles once. Use the original idempotency key to retry.

A release with a new storage layout refuses to open an older cell file and names this command: `norn cell convert <file>`. Stop everything that uses the file first. The command keeps the file as it was beside the new one (`<file>.before-23`; a run that was stopped can leave one more copy, `<file>.before-23-2`, and an unfinished `<file>.converting-23` that the next run replaces), checks every record version and table against it before it replaces anything, and can be run again if it was stopped. Older releases can't open the converted file. A damaged file is refused and stays as it was: rebuild it with the older release's `norn cell restore` first, then convert the rebuilt file. Only their owner may read the copies; an unfinished `<file>.converting-23` can already have the rights of the file itself. They are whole stores, including the keys of sealed fields, and a key destroyed later is still in them: delete them as soon as you have checked the converted store. Journal exports from older releases still restore.

`norn cell backup` writes a journal export that leaves out which version of a record a person had open when they saved. Add `--companion <file> --companion-key <keyfile>` to keep that in a sealed file next to the export; both files must stay outside the export directory. The key file holds exactly 32 random bytes and only its owner may read it (`(umask 077; head -c 32 /dev/urandom > companion.key)`). Use one key per cell, store it away from the backups, and run these commands by hand on a trusted workstation: never put the key on a host that serves the cell or takes backups unattended. To restore, pass the export directory as the source of `norn cell restore` with the same two options. Without the companion, or with a lost key, only `--without-version-records` goes on, and the restored cell records which commits lack this information. Actions saved by an older engine, by a timer or by a guest never have such a record, and a restore doesn't list those as missing. The size of a companion file shows roughly how much it holds. A backup doesn't show by itself that it can be restored: add `--try-restore DIR` to restore it into a scratch file in that directory, which is then deleted. DIR holds full, readable copies of the cell meanwhile, and they stay behind if the process is killed, so give it the same protection as the cell file and enough free space. The command fails if the restore stops or covers only part of the history. If it stops, it names the last commit that restores, if there is one.

For local execution, run an ephemeral loopback cell with `norn dev --source <path> --org <org> --env <env> [--foundation]`. Use `norn serve --source <path> --org <org> --env <env> --data-dir <path>` when the cell needs durable local state, restart recovery, probes, and operator authentication. Use `norn cell plan|apply` against a provisioned hosted cell for governed hosted pack changes. See the [authoring handbook](docs/authoring/agent-handbook.md).
