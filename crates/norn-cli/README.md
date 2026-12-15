# norn-cli

Native `norn` CLI for compiling (`@norn/authoring/v2` typed Core: `RuleIR v3`, `ActionContract v2`, `EntityIR v2`), checking, verifying, testing, serving local/self-hosted cells, and managing packs. See [QUICK_START.md](../../QUICK_START.md), `norn --help`, and the [pinned CLI contract](cli.contract.json).

## Key workflows

- **Author & check:** `norn check --source <path> [--org <org> --env <env>] [--foundation|--base <pack>] [--prove] [--lockfile FILE]`, `norn compile <path> [--out FILE] [--client-out FILE]`, `norn fmt`, `norn i18n`.
- **Verify & explain:** `norn test --source <path> <scenarios>` (or `--explore <target>`), `norn explain <kind> [id]`, `norn verify smt` (in-process Ring-0 Octagon + Simplex/Farkas solver backed by `norn-cert`; build with `--features smt-oxiz` for pure-Rust `oxiz`).
- **Packs & cells:** `norn add <pack> --from <repo>`, `norn pack diff|update <pack>`, `norn dev`, `norn serve`, `norn perform`, `norn apply`, `norn cell plan|apply|backup|restore|verify-proof`.
- **Agent surfaces:** `norn mcp [--explore]` (bounded read-only stdio MCP), `norn mount` (typed `nornfs` stubs), `norn capabilities`, `norn remote`.

## Compare evidence offline

From the repository root, run `norn completeness fixtures/completeness/commerce.json`.
This synthetic probe deliberately lacks coverage. The command prints the
findings for the supplied observations and exits
with status 1. Success requires at least one satisfied assertion and no missing
evidence, proven absences or counterexamples.

Use `norn completeness --clients matrix.json` to compare independently collected
client results. The input has a `probe` and an array of `exercises`. Each exercise
names one `surface` (cli, hosted, web or native), an `expectedAccess` (allowed
or denied) and an `outcome`. For an allowed read, supply a `projection` containing
the complete report or `evidence` containing an array of authorized batches.
The checker replays batches under the probe's assertions and bindings. It compares
the observations, coverage windows and resulting report. Reordered observations
and identical retries are equivalent. Empty evidence leaves the surface unknown.

Include a top-level `policy` when the reviewed binding requires independent actors
or a decision before an effect. Its `bindingRevision` must match the probe.
For example, the [commerce policy](../../fixtures/completeness/commerce.policy.json)
compares the reporter and collector on a settlement. Supply independently
collected observations to evaluate your own deployment.

For a denied read, supply a `deniedRead` with its citation and pins. Denial requires a sampled or
runtime-enforced observation from the client. A policy proof alone leaves that
surface unknown, as does omitting it. Conflicting pins still fail comparison.
Repeating a surface is an error. All four must match and the reference must pass.
The comparator does not authenticate the supplied evidence or contact a client.

## Review a CLI contract change

When the command tree changes, the native test fails and CI publishes the
generated JSON as a candidate. Follow the run summary to download the matching
artifact, check its SHA-256 and inspect the diff. Confirm that existing commands
and flags retain their behavior before accepting additions. Commit the reviewed
snapshot and rerun the test. CI never updates the tracked file.
