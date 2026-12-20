# `norn-olap-datafusion`

Pure-Rust Apache DataFusion OLAP engine, governed Arrow snapshot bus, live Tier-2 view execution, and governed multi-view SQL composition (Ring 1).

Extracted from `norn-cell` so default native and WebAssembly builds never compile or link DataFusion, Arrow, or Parquet unless explicitly requested by a host, such as `norn-api` with its `datafusion` feature.

## Grouped views

The native view reader pages through one cell snapshot. It applies the caller's row policy, markings and the view filter before reducing into groups. Count, exact sum and extrema accumulate in source order. The reader sorts the finished groups and applies the output limit once.

Aggregate views can scan up to 100,000 source records, 64 MiB of readable projected inputs and 10,000 groups. The record and byte budgets come from the analytical question limits. A moved snapshot returns 409. An exhausted bound returns 413 and no rows. Ordinary row queries keep their 10,000-row cap. Exact key lookups still require a declared projected key and return at most one row.
