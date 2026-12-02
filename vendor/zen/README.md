# Vendored ZEN

This directory is the ZEN rules engine and expression language from
[gorules/zen](https://github.com/gorules/zen), vendored with Norn's engine-internal
patches. `vendor/zen/provenance.json` records the upstream base commit and every patched
file, and `crates/norn-skeleton-guard/zen-pin.json` is the pin the guard checks.

The code is MIT-licensed (`LICENSE`, Copyright 2023 GoRules.io); keep that notice.

## Crates

| Crate | Directory | Norn consumer |
| --- | --- | --- |
| `zen-engine` | `core/engine` | `norn-decisions` |
| `zen-expression` | `core/expression` | `norn-expr` (and `zen-engine`, `zen-tmpl`) |
| `zen-tmpl` | `core/template` | `zen-engine` |
| `zen-types` | `core/types` | `zen-engine`, `zen-expression` |
| `zen-macros` | `core/macros` | `zen-expression` |

They are workspace members with no default features; consumers enable the Norn profile
features explicitly. The engine keeps the JDM graph evaluator with input, output,
expression, decision-table, switch and sub-decision nodes. Function (JavaScript) and
custom nodes, the HTTP module, policies, workspace analysis, node-level JSON Schema
validation, the filesystem/closure/zip loaders, the language bindings, benchmarks and
the REPL were removed.

## Taking upstream fixes

Cherry-pick under the vendored prefix: `git cherry-pick -X subtree=vendor/zen <sha>`.
