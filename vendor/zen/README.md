# Vendored ZEN

This directory is the ZEN expression language from
[gorules/zen](https://github.com/gorules/zen), vendored with Norn's engine-internal
patches. `vendor/zen/provenance.json` records the upstream base commit and every patched
file, and `crates/norn-skeleton-guard/zen-pin.json` is the pin the guard checks.

The code is MIT-licensed (`LICENSE`, Copyright 2023 GoRules.io); keep that notice.

## Crates

| Crate | Directory | Norn consumer |
| --- | --- | --- |
| `zen-expression` | `core/expression` | `norn-expr` (and `zen-tmpl`) |
| `zen-tmpl` | `core/template` | — |
| `zen-types` | `core/types` | `zen-expression` |
| `zen-macros` | `core/macros` | `zen-expression` |

They are workspace members with no default features; consumers enable the Norn profile
features explicitly. The upstream `zen-engine` JDM graph evaluator is retired: Norn runs
decision graphs on its own engine in `norn-expr`, and the skeleton guard forbids
`zen-engine` from returning. The language bindings, benchmarks and the REPL were
removed.

## Taking upstream fixes

Cherry-pick under the vendored prefix: `git cherry-pick -X subtree=vendor/zen <sha>`.
