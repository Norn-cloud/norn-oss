# norn-cli

Native `norn` CLI for compiling, checking, formatting and running typed definitions. See the [quickstart](../../QUICK_START.md), `norn --help` and the [pinned CLI contract](cli.contract.json).

## Compare evidence offline

From the repository root, run `norn completeness fixtures/completeness/commerce.json`.
This synthetic probe deliberately lacks coverage. The command prints the
[reference findings](../../fixtures/completeness/commerce.report.json) and exits
with status 1. Success requires at least one satisfied assertion and no missing
evidence, proven absences or counterexamples.

Use `norn completeness --clients matrix.json` to compare independently collected
client results. The input has a `probe` and an array of `exercises`. Each exercise
names one `surface` (cli, hosted, web or native), an `expectedAccess` (allowed
or denied) and an `outcome`. Supply a `projection` containing the complete report
or a `deniedRead` with its citation and pins. Denial requires a sampled or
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
