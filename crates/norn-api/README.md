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

## Named guest access on a native cell

The cell owns its grants and activity log. A launcher may list destinations.
Only a customer administrator or owner can approve access on the destination
cell. Each request carries `orgId` and `environmentId` in the query and a
signed interactive bearer token from the cell's configured issuer. Keep the
issuer, verification keys, clock and SQLite storage under customer control.
For isolated operation, use a local issuer and key endpoint or supply a
locally configured verifier and trusted clock to [guest dispatch](src/guest/routes.rs).
A missing clock, an observed clock regression or unavailable signing keys
prevent use. No remote directory lookup grants access.

Use the [signed fixture](../norn-cli/src/local/serve_tests/guest.rs) and
[typed policies](../norn-cli/tests/fixtures/v2/guest_review.ts) in an isolated
cell. The customer token needs an explicit environment and a stable signed
`norn.accountablePerson`. Send `POST /v1/guest/grants` with an approval like
the following, replacing the example expiry with a future Unix timestamp in seconds.

```json
{
  "operation": "approve",
  "approval": {
    "grantId": "review-1",
    "subject": "external-subject",
    "personId": "visitor",
    "firmId": "reviewers",
    "engagementId": "december",
    "purpose": "Inspect the closing record",
    "expiresAt": 1798758000,
    "scope": {
      "kind": "evidence",
      "objectType": "archive.Record",
      "objectId": "entry-1",
      "version": 1,
      "fields": ["reference"]
    }
  }
}
```

The issuer and opaque subject identify one local person. Email, firm and
engagement cannot identify or authorize the caller. The cell checks the
sponsor's permissions and separately evaluates the guest's direct entitlement
and authored read policy. Keep the `guest_evidence` role on the read policy
and put write actions on their own policy. A grant covers one exact current
record version and up to 32 named scalar fields. Existing disclosure and
masking rules still apply. A held or missing field cannot be requested as
an unmasked fallback.

After approval, use the returned grant binding in a fresh token for that
subject. The standard `iss`, `aud`, `sub`, `iat` and `exp` claims are
required. The token lifetime is at most 300 seconds. A guest uses this
`norn` claim, with the cell's actual binding and interactive authentication method.

```json
{
  "kind": "user",
  "org": "org_demo",
  "env": "staging",
  "role": "guest",
  "amr": "password",
  "guest": { "grantId": "review-1", "generation": 1, "revision": 1 }
}
```

`GET /v1/guest/access` returns the cell, current binding, expiry and effective
scope. Send that exact scope to `POST /v1/guest/evidence`. The response contains
the projected values and masked field names. Guest tokens have no employee
roles, service credentials, ordinary object or history access, reveal, action,
export, connector, autonomous work or publication rights. Ordinary access
requires an independently authorized identity. Discard guest context on a
cell or identity change. Responses specify `Cache-Control: no-store`. Invalid
credentials return 401. Unavailable grants return 403 without distinguishing a
missing approval from expiry or revocation.

### Renew, revoke and audit

Use the same grants endpoint with `operation` set to `renew`, `revoke` or
`reissue` and the current binding in `grant`. Renewal extends live access.
Reissue requires an expired or revoked grant. Both require a new `expiresAt`.
Each change advances the revision and reissue advances the generation.
Neither changes the person or scope. A stale token never selects another grant.

For bulk removal send `{"operation":"revokeEngagement","firmId":"reviewers","engagementId":"december"}`
to each affected cell. The returned cell identity, commit sequence and changed
bindings confirm that cell alone. An unreachable cell remains unconfirmed and
continues to enforce its local log and expiry. A batch with no matches or
more than 256 unrevoked grants fails without partial removal. Use individual
revocation for larger groups. Authorized customer administrators can inspect
`GET /v1/guest/audit` with an additional `grantId` query parameter. It returns
the current approval and the latest 100 activities, newest first, with a
truncation indicator. Protect the log and backups as sensitive customer data.

### Suggest a staging view change

A separate approval can name
`{"kind":"proposal","artifactId":"archive.Record.entity","viewId":"archive.summary","version":2}`.
Here `version` is the active definitions version in the environment named
`staging`. This grants no record access. Only the sort order and default
page size of that existing view may change. The sponsor and the reviewing
customer must be able to read both the source collection and the named view.
In the fixture, `clerk` grants source access and `view_reviewer` grants access
to `archive.summary`. An owner with only `clerk` can read the record but cannot
sponsor, review or publish a change to the view. The customer supplies editable
source through their own process. Compile the change with `norn compile`.

1. Send `{proposalId, artifactJson}` to `POST /v1/guest/proposals:preflight`.
   Use the single compiled entity envelope as a JSON string. Other edits
   return 422. The entire request must fit the 65,536-byte route bound.
2. Submit `{draft, preflight}` to `POST /v1/guest/proposals` with the exact
   draft and returned preflight. The response includes a selection and
   commit sequence. An identical retry checks current authority before
   returning the original sequence. A changed preflight requires a fresh review.
3. An independent authorized customer sends the selection to
   `POST /v1/guest/proposals:review`. Inspect the retained bytes, before and
   after settings, and definition plan. No replacement content is accepted.
4. The reviewing customer sends `{selection, expectedSnapshot}` to
   `POST /v1/guest/proposals:publish` using `plan.impactSnapshot`.
   A changed review or cell state requires another review. The install and
   publisher audit share one commit. Later revocation leaves installed
   customer definitions in force.

See the [restart and publication tests](../norn-cli/src/local/serve_tests/guest/proposals.rs)
for the signed request sequence.
