# norn-pack-lock

Verifies the pack lock, stages three-way pack updates and checks each staged receipt again before it writes files or moves the lock. `norn add` and `norn pack` in [norn-cli](../norn-cli/README.md) are thin callers. See the [Rust API](src/lib.rs) and [crate boundary](../norn-skeleton-guard/src/boundaries/registry.rs).

An update is written only while the lock entry still matches the receipt it was staged against. The caller supplies the project files (`Project`) and the upstream (`Repository`), so this crate reads and writes no file, runs no process and reads no environment variable; it only resolves the path of a local upstream. `norn-cli` supplies the no-follow filesystem and the private git cache.
