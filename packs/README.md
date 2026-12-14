# Zero-CI Ontology Packs (`packs/`)

Domain, normative-overlay, connector, and lexicon packs that are **not**
embedded engine test fixtures live under `packs/` rather than `registry/packs/`.

## Why `packs/` is outside Rust / WASM / TS CI

- `registry/core/` and fixture packs under `registry/packs/` are loaded directly by
  Rust engine tests (`norn-checker`, `norn-cell`, `norn-api`, `norn-cell-rivet`),
  so editing them marks affected engine crates in Moon.
- Packs under `packs/` follow Norn's **Zero-CI downstream model**: excluded from
  `.moon/tasks/all.yml` (`rust-shared`, `rust`, `wasm-shared`, `wasm`, `typescript`),
  so pack edits do not trigger engine CI shards.

## Authoring and Checking Locally

Write definitions in `@norn/authoring/v2` (typed Core) or `@norn/authoring` and
check locally with `norn`:

```bash
norn check --source packs/<pack-id>/<pack-id>.ts --foundation
```

Downstream `norn.json` projects copy and merge packs with `norn add` and
`norn pack diff|update`. Admission is governed by checker receipts and atomic
`install_retained_definition` migrations — never per-pack CI workflows.
