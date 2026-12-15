# norn-tests-runtime

Consolidated integration test binary for runtime, IO, DataFusion, authoring, and worker workspace crates (`norn-authoring`, `norn-intake-gateway`, `norn-kpi-bench`, `norn-olap-datafusion`, `norn-testkit`, `norn-workers`).

Links those suites into one ELF test binary (`tests/suites.rs`) via `#[path]` without moving test sources out of their owning crates.
