# norn-expr

`norn-expr` is a compatibility crate for the surviving Ring-0 fuel and temporal APIs. The evaluator and temporal implementation live in `norn-core`.

## Exports

[`src/lib.rs`](src/lib.rs) re-exports fuel types and cost helpers from `norn-core`, along with temporal naming-series, timestamp, and timezone helpers. Its `temporal` module also exposes Allen interval relations implemented in [`src/temporal/allen.rs`](src/temporal/allen.rs) and [`src/temporal/allen_core.rs`](src/temporal/allen_core.rs).

## Pinned timezone data

[`data/tzdb/`](data/tzdb/) contains the offline IANA timezone database bundles used by `norn-core` and the registry's IANA TZDB source records. Keep these checked-in bundles available for deterministic temporal resolution.
