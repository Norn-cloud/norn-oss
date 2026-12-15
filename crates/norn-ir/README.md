# norn-ir

Typed v2 IR (`CoreProgram`, `RuleIR v3`, `ActionContract v2`, `EntityIR v2`), serialization and schemas. See the [Rust API](src/lib.rs) and [admission checks](../norn-checker/src/lib.rs).

The [direct artifact-write predicate](src/artifact_governance.rs) refuses direct `Approved` and `Active` writes for authority-bearing kinds. Evidence-only `SourceSchema` remains writable at every lifecycle. See the [runtime test](tests/artifact_governance.rs) for the scope of `INV-ART-DIRECT-WRITE-PREDICATE`.
