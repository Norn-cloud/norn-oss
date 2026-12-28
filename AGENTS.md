# Norn contributor rules

The rules live in three AEL specs that CI checks against the code. Read the one for your work before you edit.

| Work | Spec | Also read |
| --- | --- | --- |
| Engine, checker, proofs, hosts, CI | [.ael/engine.k](.ael/engine.k) | [CONTRIBUTING.md](CONTRIBUTING.md), [C4](docs/architecture/C4.md) |
| App, pack, policy, connector | [.ael/domain.k](.ael/domain.k) | [norn-authoring skill](.agents/skills/norn-authoring/SKILL.md), [handbook](docs/authoring/agent-handbook.md) |
| Screen, shell, map | [.ael/ui.k](.ael/ui.k), [.ael/domain.k](.ael/domain.k) | [norn-ui-authoring skill](.agents/skills/norn-ui-authoring/SKILL.md), [DESIGN.md](DESIGN.md) |

`bun scripts/ci/ael-check.ts` checks all specs. A new rule goes in a spec with its verifier or an honest gap, not in Markdown.

## Every change

- State who can do what afterwards, what is refused and what stays the same. Compare the running result with that. Passing checks do not replace the comparison.
- One owner per change. The author never reviews their own change.
- Change typed source, then regenerate. Never edit generated IR, OpenAPI, SDK or API index files. Refresh the API index with `bun tools/lint/api.mjs --write`.
- Write no comments, suppressions, attribution footers, or internal, customer or person names in files, commits or pull requests.
- Report checked proofs, exhaustive finite checks, structural checks, runtime enforcement, samples and unknowns separately.

## Engine

- Use `RUSTUP_TOOLCHAIN=1.100.0`. After a dependency change run `bun scripts/ci/moon-crates.ts`.
- Before pushing run `norn-gate check` (`--no-proofs` and `--no-cargo` opt out). Never weaken a guard to pass.
- `norn-gate registry boundaries` lists allowed crate dependencies. `norn-gate registry laws` lists allowed ambient readers.
- Seal a boundary with a type before adding a guard. Delete a test only when a proof and a sealed type cover all it asserts.

## Apps

- Run `norn check`, then `norn test --source . <scenarios>`, with the installed CLI. Apps have no CI, engine build, separate frontend or login.
- Reuse a pack with `norn add` before declaring anything. Try the result as an allowed and as an unauthorized actor.
