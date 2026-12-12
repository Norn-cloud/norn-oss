# norn-cell

Transactional cell storage over a host-provided SQL engine. The default `native` feature selects SQLite and native export and restore. See the [Rust API](src/lib.rs), [engine](src/engine.rs) and [storage and replay suites](tests/suites.rs).

## Read capabilities

Give caller code a `CellStore<'_, E>` from `SqliteCell::store()` or `HostStore::caller_store()`. Call `read(&authority)` to get a `GovernedReadView`. Pass the view directly when the consumer needs only the already resolved caller. Object, list, query, action observation, export and mirror operations apply the existing role and scope checks.

Host adapters now open a `HostStore`. The driver owner retains privileged storage access through `SqliteCell::owner()`. Keep this handle and its `HostReader` inside trusted code that resolves grants, implements transactions or checks storage evidence. A caller borrow cannot recover the owner or issue grants. Passing the driver itself gives the recipient host privileges.
