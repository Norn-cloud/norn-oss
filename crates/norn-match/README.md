# norn-match

Pure analysis and compilation of `norn_ir::v2::matching::MatchTable`: exhaustiveness with replayable missing rows, unreachable arms and `unique` overlaps, plus a decision DAG compiled under a node budget and stepped by a cursor that hands guards back to the caller. Ring 0: depends on `norn-ir` only, exact `i128` decimal units, every analysis budgeted. See the [Rust API](src/lib.rs).
