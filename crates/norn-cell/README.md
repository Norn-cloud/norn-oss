# norn-cell

Transactional cell storage over a host-provided SQL engine. The default `native` feature selects SQLite and native export and restore. See the [Rust API](src/lib.rs), [engine](src/engine.rs) and [storage and replay suites](tests/suites.rs).
