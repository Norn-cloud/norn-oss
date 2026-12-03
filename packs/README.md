# Zero-CI Ontology Packs (`packs/`)

Domain, normative-overlay, connector, and lexicon packs that are **not**
embedded engine test fixtures live under `packs/` rather than `registry/packs/`.

## Why `packs/` is outside Rust / WASM / TS CI

- `registry/core/` and the fixture packs under `registry/packs/` are loaded
  directly by Rust engine tests (`norn-checker`, `norn-cell`, `norn-api`,
  `norn-cell-rivet`), so editing them marks affected engine crates in Moon.
- Packs under `packs/` follow Norn's **Zero-CI downstream model**: they are
  excluded from `.moon/tasks/all.yml` (`rust-shared`, `rust`, `wasm-shared`,
  `wasm`, `typescript`), so updating or adding an ontology pack does **not**
  trigger Rust/WASM/TS CI shards.

## Authoring and Checking Locally

Write definitions in typed TypeScript (`@norn/authoring`) and check them locally
or in-browser with the native checker:

```bash
norn check --source packs/<pack-id>/<pack-id>.ts --base registry/core/artifacts
```

Admission is governed by the checker receipt and atomic
`install_retained_definition` migration when installing into a cell — never by
per-pack GitHub Actions workflows.
