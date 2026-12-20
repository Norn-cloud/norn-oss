# Review one file rename in a self-hosted cell

`norn serve drive` runs an opt-in workflow for one Microsoft 365 file. A requester proposes a name. A different reviewer approves it and releases the update. The cell records those decisions and separately records the result of the delegated provider call. The [typed workflow](../crates/norn-cli/src/local/serve/drive.ts) defines the grants, marking, view, review rule and connector command.

This is a low-volume, single-operation profile. It uses a dedicated SQLite database and the native Norn host. It requires no Norn Cloud service. The customer's existing application handles interactive sign-in. There is no password, session, guest, directory administration or token issuance endpoint.

## Trust configuration

Use a customer-controlled directory, protected data directory and trusted configuration file. These synthetic values illustrate the bindings.

```json
{
  "directory": {
    "scope": { "orgId": "org_demo", "environmentId": "dev" },
    "tenant": "11111111-1111-1111-1111-111111111111",
    "audience": "22222222-2222-2222-2222-222222222222",
    "client": "33333333-3333-3333-3333-333333333333",
    "groups": {
      "66666666-6666-6666-6666-666666666666": "drive_requester",
      "77777777-7777-7777-7777-777777777777": "drive_reviewer",
      "88888888-8888-8888-8888-888888888888": "drive_cleared"
    }
  },
  "target": {
    "drive": "b!demo",
    "parent": "parent-a",
    "item": "item-a",
    "users": [
      "44444444-4444-4444-4444-444444444444",
      "55555555-5555-5555-5555-555555555555"
    ]
  }
}
```

* `tenant` is the Entra directory ID, `audience` is the API application's ID and `client` is the permitted calling application's ID. Use distinct API and client registrations. The organization and environment must each use 1–64 lowercase letters, digits, hyphens or underscores. The API exposes the single delegated scope `Norn.org_demo.dev` for this example. The signed scope and request scope must both match the cell.
* One tenant group ID maps to each declared role. The `users` list binds reviewed source user object IDs in this tenant to their Norn principals. Membership or a user binding alone confers no file access. IDs are lowercase GUIDs. Email, display names, token role claims and token group claims do not grant rights.
* The credential file holds the API application's secret for [on-behalf-of exchange](https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-on-behalf-of-flow). Use an owner-only file with a single printable secret or the scoped file format with `org`, `env` and `token`. The process reads it at startup. Keep it out of arguments, config, the database and logs. Restart to rotate it. The adapter requests delegated Microsoft Graph `User.Read` and `Files.ReadWrite`. Missing consent or inaccessible account fields close the operation. There is no application-only fallback.
* Supply a fresh database directory. The scope, policy, source IDs, users, group mappings and admitted definitions bind the cell on first open. Changes to these require a separately reviewed migration. Ordinary serving refuses the bound database. Keep one writer, restrict access to the files and backups, and keep the system clock accurate. Anyone with database or process control is inside the trust boundary.

```sh
norn serve drive --org org_demo --env dev --data-dir ./drive-state \
  --config ./drive.json --client-secret-file ./api-secret --bind 127.0.0.1:4040
```

The listener accepts loopback addresses only. Use authenticated, encrypted transport to the deployment boundary. Keep bearer tokens and request bodies out of access logs. Production provider URLs are fixed to Microsoft's public cloud and redirects are disabled.

## Call the host

Send `Authorization: Bearer <API-access-token>` on every request. Append the exact query `?orgId=org_demo&environmentId=dev` to each path below. The profile uses a tenant-specific [Entra v2 access token](https://learn.microsoft.com/en-us/entra/identity-platform/claims-validation) signed with RS256, a nonempty subject, an immutable tenant and object ID, the configured caller and audience, and the [optional member claim](https://learn.microsoft.com/en-us/entra/identity-platform/optional-claims-reference) `acct=0`. It checks issuer, tenant discovery, key ID, signature, issue time, validity interval and a maximum 90-minute lifetime. External identity providers indicated by a different `idp`, app tokens, ID tokens, guests and tokens carrying a Norn identity are outside this profile.

| Step | Request | Result |
| --- | --- | --- |
| Identify | `GET /v1/drive/item` | Bound item ID and current quoted ETag |
| Propose | `POST /v2/actions/drive.propose` | A durable, marked `drive.Rename` record |
| Inspect | `GET /v1/objects/drive.Rename/file` | The governed row with the original name masked |
| Inspect | `GET /v1/views/drive.pending` | The pending projection on hosts with view execution |
| Approve | `POST /v2/actions/drive.approve` | A separate reviewer's approval of the exact revision and name |
| Preview | `POST /v2/actions/drive.release/preflight` | An advisory decision without a write |
| Release | `POST /v2/actions/drive.release` | A local receipt and, on confirmation, a delivery digest and new revision |

Use a JSON body like this for the actions. Keep the quotes inside the revision string.

```json
{ "revision": "\"v1\"", "requested": "reviewed.txt", "idempotencyKey": "this-review" }
```

The requester chooses a key for the proposal. The reviewer chooses one key for approval and reuses it with the same body for release and retries. The host scopes each key to the actor, cell and action. All three actions support the `/preflight` suffix. The server supplies the target, original name and actor. Both filenames must be ASCII letters, digits, hyphens or underscores followed by `.txt`, up to 128 bytes total. This profile serves no generic actions, other views, exports, reveal endpoint, subscriptions, search, MCP, AI or background dispatcher.

## Revocation and recovery

Every request exchanges the signed caller assertion and checks the [current enabled member](https://learn.microsoft.com/en-us/graph/api/user-get?view=graph-rest-1.0), [transitive group membership](https://learn.microsoft.com/en-us/graph/api/directoryobject-checkmembergroups?view=graph-rest-1.0), file identity, parent, [tenant](https://learn.microsoft.com/en-us/graph/api/resources/sharepointids?view=graph-rest-1.0) and [caller-visible permissions](https://learn.microsoft.com/en-us/graph/api/driveitem-list-permissions?view=graph-rest-1.0). The host discards each authorization snapshot after the request and rejects it at ten seconds or token expiry. Disable the account, remove group membership or remove the file permission at the source. Access ends when the corresponding provider read reflects the change. Directory propagation delay and races between independent provider reads remain possible.

The cell supports named `grantedToV2.user.id` entries with one recognized role, `read`, `write` or `owner`. All actions require write access. Every visible grantee must be reviewed. Links, invitations, expiring grants, group grants, unmapped entries, paging, missing fields, remote items and moved files close access. [Graph can omit inheritance information](https://learn.microsoft.com/en-us/graph/api/resources/permission?view=graph-rest-1.0). The adapter evaluates the returned effective named rights without inferring direct ownership, reconstructing a sharing hierarchy or importing sensitivity labels. A mandatory local marking requires `drive_cleared` alongside a workflow role. It applies to reads, the dependent view, actions and receipts.

Release rechecks the caller, source rights, local action authorization, exact approved request and independent reviewer after staging the command. The only external effect is a [conditional name update](https://learn.microsoft.com/en-us/graph/api/driveitem-update?view=graph-rest-1.0) with the original `If-Match` and the delegated token. The host checks access again before disclosing the result. A local `released` row records authorization only. A successful response must identify the same file and parent, name the approved replacement and supply a changed version. The outbox records the result so an authorized retry can check it against the current file without resending the PATCH.

SQLite and Graph do not commit atomically. After an interrupted claim, conditional failure, ambiguous response or restore fence, keep the cell closed to further writes. Preserve the journal and obtain authoritative provider audit evidence. A matching filename alone cannot establish delivery. This profile has no automated reconciliation, reissue or rollback. Do not clear the outbox or start a replacement cell to retry an unresolved command.

## Evidence boundary

The [native tests](../crates/norn-api/src/runtime/drive/tests.rs) generate temporary signing keys and use loopback discovery, key, token and Graph endpoints. They exercise the signed API token boundary, durable host, typed actions, outbox, conditional request and retry. The customer's interactive sign-in, cloud endpoints and consent are simulated. No live tenant, SAML, SCIM, general ACL synchronization or cross-source derived output is covered.

To regenerate the test fixture from the same source the host compiles, run from the repository root with the matching CLI.

```sh
(cd crates/norn-cli/src/local/serve && norn compile drive.ts --org org_demo --env dev \
  --out ../../../../norn-api/tests/fixtures/drive.generated.json)
```
