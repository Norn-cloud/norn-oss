# Norn

Norn is an embedded Rust core for typed definitions, checked decisions and transactional cells.
The checker issues content-addressed admission receipts; the kernel admits effects;
SQLite cells record ordered commits (storage v13 with rebuildable link-claim frontier and source delete tombstones). TypeScript definitions compile to the same IR.

Start with [the quickstart](QUICK_START.md) or, for coding agents authoring apps, the
[CURRENT-only Agent Handbook](docs/authoring/agent-handbook.md). Run native Rust `norn`
(`check --source`, `compile`, `fmt`, `test`, `dev`, `mcp`, `eval`, `cell`, `perform`, `pack`) and the
TypeScript project/SDK CLI `norn-ts` (`setup`, `init`, `codegen`, `dev`, `plan`, `apply` in
`tools/norn-ts`). Embed `norn-cell` and `norn-kernel` for execution; `packages/norn-sdk`
contains generated core wire types. Crate READMEs describe the APIs.

Norn-owned code is Apache-2.0. Third-party licences and notices remain intact.
