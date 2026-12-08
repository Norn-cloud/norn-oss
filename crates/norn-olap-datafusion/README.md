# `norn-olap-datafusion`

Pure-Rust Apache DataFusion OLAP engine, Vortex `TableProvider`, VIEW-ENGINE-1 transform evaluator, and governed multi-view SQL composition (Ring 1).

Extracted from `norn-cell` so default native and WebAssembly builds never compile or link DataFusion, Arrow, or Parquet unless explicitly requested by a host (`norn-cell-do`, `norn-cell-rivet`, `norn-api`).
