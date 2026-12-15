# norn-projections

`norn-projections` is an implemented ring 0 crate in the pure, portable core.
It projects admitted IR to SQLite DDL, Cedar schemas, lifecycle diagrams,
MCP tools, and tool manifests. Projections are one-way.
Its dependency boundary is in the guard's boundary registry and enforced by `norn-skeleton-guard`.
