# norn-api

Host-neutral actions, reads and admission services for Norn transports. See the [service API](src/lib.rs), [wire types](src/contracts.rs) and [generated OpenAPI](../../sdks/openapi/norn-api.openapi.json). Run `norn openapi` to regenerate the wire contract.

## Reviewing protected pack changes

Construct a [PackSeal](src/host/pack_seal.rs) from the offline root’s public key,
the trusted release and its protected artifact IDs. Pin semantic inputs explicitly
when the dependency graph omits them. Provision and reopen every writer with
`LocalCell::open_sealed_wal_file` and the same policy.

For an override, inspect the active and proposed admitted sets independently.
Call `pack_seal_review_bytes(expected_version, proposed, reason)` with the full
canonical proposed set. The host checks the retained history and binds the
review to the cell, scope, version and exact set digests. The operator must
check the returned bytes before signing offline. Keep the signing key off the
host. Mount the policy with `PackSeal::with_approval` and apply through the
ordinary authorized install path. A rollback requires its own review.

Use `audit_pack_seal(version)` for the rationale at one install and
`pack_seal_deviations()` for current differences from the trusted release.
An unchanged install can carry forward earlier deviations. An absent policy
or failed audit gives no assurance.
