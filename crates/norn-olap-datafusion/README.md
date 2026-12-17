# `norn-olap-datafusion`

Pure-Rust Apache DataFusion OLAP engine, governed Arrow snapshot bus, live Tier-2 view execution, and governed multi-view SQL composition (Ring 1).

Extracted from `norn-cell` so default native and WebAssembly builds never compile or link DataFusion, Arrow, or Parquet unless explicitly requested by a host, such as `norn-api` with its `datafusion` feature.
