# Contributing

Discuss substantial changes in an issue. Use `RUSTUP_TOOLCHAIN=1.100.0` and install
`norn-gate` (`cargo install --locked --path crates/norn-skeleton-guard --bin norn-gate`)
plus `bun scripts/ci/install-githooks.ts`. Run `norn-gate check` for full CI confidence
(guards, locks, name-gate, Verus, Spock, cargo; `--no-proofs` / `--no-cargo` to opt out).
PR CI runs Verus proofs, Spock specs, and fast deterministic checks; nightly and
pre-release runs execute `insta` snapshots, Hegel PBT, and VOPR/DPOR simulation.

Submit only original work or material with compatible rights—never customer data,
credentials, or extracted vendor code. Regenerate generated files from admitted source.

Norn-owned code is Apache-2.0. The `cla` check confirms agreement to the terms below
before merge; sign only for yourself or an authorised organisation.

## Replaying simulation failures

Use the failing commit and the JSON files in its `simulation-*` artifact.
The numbered files contain the exact operations. Replaying a seed alone also
depends on the generator at that revision.

```sh
cargo test --locked -p norn-cell --test suites -- --ignored --exact vopr::replay_history --nocapture < history.json
cargo test --locked -p norn-cell --test suites -- --ignored --exact cell_host::replay_host_history --nocapture < host.json
cargo test --locked -p norn-cell --test suites -- --ignored --exact vopr::replay_contention --nocapture < contention.json
python3 -B scripts/ci/crash_recovery.py
```

Use a `VOPR_ORIGINAL` or `VOPR_REDUCED` file for the first command and a
`HEGEL_TRACE` file for the second. A `HEGEL_PREFIX` file contains the
executed steps when replay could not reproduce the original failure.
Use a `MEMORY_ORIGINAL` or `MEMORY_REDUCED` file for the third command.
Consult the corresponding log for the seed and generator diagnostic.
The last command requires a Unix host. It kills a worker at each commit
point and checks recovery in another process. Use `--smoke` for the four
cases run by the native PR shard when it includes the cell. In both WAL
and DELETE mode, kill one worker after the receipt write and another after
commit. Each case checks two retries and a follow-up write.
The crash tests cover process death while the OS remains live. The seeded
campaign samples histories. The exhaustive schedule comparisons apply only
to the finite programs defined by each test.

For the offline Rivet campaign, save the JSON following `RIVET_CAMPAIGN`
in the native job log as `campaign.json` in the repository root. Run

```sh
(cd crates/norn-cell-rivet && cargo test --locked --test disaggregated_actors -- --ignored --exact history::actor_histories --nocapture --test-threads=1) < campaign.json
```

This replays the embedded SQLite page transport, search actor publication
and state vector inputs from the same revision. The simulated stores run
in process and do not require a cluster.

## Changing workflows and CI gates

Changes to `.github/`, `scripts/ci/`, Moon config, and `crates/norn-skeleton-guard/`
require `.github/CODEOWNERS` approval. Fork PR workflows run on GitHub-hosted runners
only after maintainer approval (`norn-gate registry repo-settings`).

## Contributor licence agreement — version 1

These terms cover original code, documentation and other material you intentionally
submit for inclusion in `Norn-cloud/norn-oss` (your "Contributions"). Material clearly
marked as third-party work or as not intended for inclusion is not your original
Contribution. "Maintainers" means the people responsible for that repository.
This agreement is independent of the Apache Software Foundation.

### Individual agreement

1. **Ownership remains yours.** You keep your copyright and may use your work
   elsewhere. This agreement does not assign ownership or require you to provide
   future work or support.
2. **Copyright permission.** You permit the Maintainers, their successors and
   everyone receiving Norn to use, copy, change, publish, distribute and sublicense
   your Contributions. This includes releasing them under Apache-2.0 or another
   licence, including a commercial licence. This non-exclusive permission applies
   everywhere, lasts indefinitely, carries no royalty or fee and cannot be withdrawn.
3. **Patent permission.** For patent claims you control that are necessarily
   practised by your Contribution, alone or combined with Norn as submitted, you
   allow recipients to manufacture it, have a contractor manufacture it, use it,
   market it, sell it, import it and transfer it. This permission has the same
   duration, territory and cost terms as the copyright permission. It ends for a
   recipient who starts patent litigation alleging that your Contribution or Norn
   infringes a patent.
4. **Authority and provenance.** You confirm that you can grant these permissions.
   You identify third-party material and applicable terms instead of claiming it
   as your own. If an employer or another party owns relevant rights, obtain that
   party's permission or have its authorised representative complete the corporate
   agreement before submitting the affected work.
5. **No warranty.** Unless you separately agree otherwise, you provide your
   Contributions without a promise about fitness, correctness or freedom from
   infringement. Tell the Maintainers if you learn that a material statement you
   made about your authority or a Contribution's provenance was incorrect.

### Corporate agreement

An authorised representative may accept this section for an organisation by
identifying its legal name and the contributors it covers in the signing pull
request. The representative confirms that they can bind that organisation.

The organisation grants the copyright and patent permissions in sections 2 and 3
for Contributions it owns that the identified contributors intentionally submit.
It confirms that those submissions are authorised and that disclosed third-party
rights are respected. It retains ownership and makes no additional warranty or
support commitment. It may notify the Maintainers that a contributor is no longer
authorised for future submissions; permissions already granted remain in effect.
Each contributor must also accept the individual agreement for rights they hold.

### Signing

Read these terms, then add this line to your pull request description:

> I have read the Norn CLA v1 and agree to its applicable individual and corporate terms.

Only sign the corporate terms when authorised, and identify the organisation and
covered contributors as described above. Editing the description re-runs the
`cla` check. When the pull request merges, the `cla` workflow records your assent
on the separate `cla-signatures` branch, so later pull requests need no signing
line. A changed agreement uses a new signature version; an earlier signature must
not be presented as acceptance of changed terms.
