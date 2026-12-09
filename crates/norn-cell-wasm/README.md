# norn-cell-wasm

Browser local cell: the v2 commit checks and the action's core rules over a pinned snapshot, through the same `decide` the server cell runs. It answers a preflight (`norn/refusal@2` or an optimistic preview) and never issues a receipt. See the [exports](src/wasm.rs) and the [native/WASM parity run](tests/parity/parity.mjs).
