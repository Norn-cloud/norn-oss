# Machine version proofs reference

## [VersionProof.lean](VersionProof.lean)

### `projectVersion`

Expose successful machine values as mathematical naturals. Fail/diverge
remain distinguishable from a successful overflow refusal.

### `version_correspondence`

The fresh Aeneas translation of the production Rust file returns exactly
the reference successor for every machine u64, including exhaustion.
