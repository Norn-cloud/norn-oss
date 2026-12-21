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
* The credential file holds the API application's secret for [on-behalf-of exchange](https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-on-behalf-of-flow). Use an owner-only file with a single 16–4096 byte printable secret without whitespace or the scoped file format with `org`, `env` and `token`. The process reads it at startup. Keep it out of arguments, config, the database and logs. Restart to rotate it.
* The profile requires pre-existing delegated Microsoft Graph `User.Read` and [`Files.SelectedOperations.Selected`](https://learn.microsoft.com/en-us/graph/permissions-selected-overview) consent, with an existing, customer-reviewed application assignment that permits [metadata writes on the selected file](https://learn.microsoft.com/en-us/graph/permissions-selected-overview#roles). An assignment that permits only reads can allow inspection and still prevent the rename. Use only a resource that already meets these conditions. [Adding a file or folder assignment breaks permission inheritance on that resource](https://learn.microsoft.com/en-us/graph/permissions-selected-overview). Leave the profile disabled if the assignment is absent. Both people must be able to access the file through that assignment and their own named rights. [Personal file scopes](https://learn.microsoft.com/en-us/graph/permissions-reference#filesreadwrite) alone cannot establish access to a shared work file. Norn creates no grants, changes no ACLs and has no application-only fallback.
* Use an API registration with only the two required delegated Graph permissions. [Prior consent](https://learn.microsoft.com/en-us/entra/msal/javascript/browser/resources-and-scopes) can affect which scopes are returned. The exchange must return exactly the requested scopes, as short names or under `https://graph.microsoft.com/`. The profile accepts the canonical and lowercase spelling of each name. Missing consent, a missing resource assignment, an unreadable `accountEnabled` or `userType` field, an unsupported scope or an unrecognized permission shape closes the operation.
* Supply a fresh database directory. The provisioning transaction binds the scope, policy, source IDs, users, group mappings and admitted definitions to the first commit. A restart checks both that record and the stored binding. Keep the original order of the user IDs and preserve the matching workflow and CLI version. Even reordering the list or changing the compiled receipt prevents restart. Changes to the binding require a separately reviewed migration. Ordinary serving refuses the bound database. Keep one writer, restrict access to the files and backups, and keep the system clock accurate. Anyone with database or process control is inside the trust boundary.

```sh
norn serve drive --org org_demo --env dev --data-dir ./drive-state \
  --config ./drive.json --client-secret-file ./api-secret --bind 127.0.0.1:4040
```

The listener accepts loopback addresses only and prints the bound address at startup. On Unix, SIGINT and SIGTERM stop admission and drain active requests. Restart to rotate credentials. SIGHUP leaves the binding and credential unchanged. Use authenticated, encrypted transport to the deployment boundary. Keep bearer tokens and request bodies out of access logs. Production provider URLs are fixed to Microsoft's public cloud and redirects are disabled.

The listener caps request bodies at 4 KiB before decoding and sets the cache policy to private, no-store even on an early refusal. The host admits one operation at a time, including authentication. This bounds concurrent provider traffic. A token with plausible claims and an invalid signature can occupy that slot during key discovery. Restrict access to the listener and rate-limit requests at the deployment boundary. A competing request receives `drive.busy`.

## Call the host

Send `Authorization: Bearer <API-access-token>` on every request. Append the exact query `?orgId=org_demo&environmentId=dev` to each path below. The profile uses a tenant-specific [Entra v2 access token](https://learn.microsoft.com/en-us/entra/identity-platform/claims-validation) signed with RS256, a nonempty subject, an immutable tenant and object ID, the configured caller and audience, and the [optional member claim](https://learn.microsoft.com/en-us/entra/identity-platform/optional-claims-reference) `acct=0`. It checks issuer, tenant discovery, key ID, signature, issue time, validity interval and a maximum 90-minute interval from `iat` to `exp`. There is no clock leeway. Requests outside this profile are denied even if the issuer permits a longer lifetime. External identity providers indicated by a different `idp`, app tokens, ID tokens, guests and tokens carrying a Norn identity are outside this profile.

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

Before granting access, the host exchanges the signed caller assertion and checks the [current enabled member](https://learn.microsoft.com/en-us/graph/api/user-get?view=graph-rest-1.0), [transitive group membership](https://learn.microsoft.com/en-us/graph/api/directoryobject-checkmembergroups?view=graph-rest-1.0), file identity, parent, [tenant](https://learn.microsoft.com/en-us/graph/api/resources/sharepointids?view=graph-rest-1.0) and [caller-visible permissions](https://learn.microsoft.com/en-us/graph/api/driveitem-list-permissions?view=graph-rest-1.0). The host refreshes discovery and keys on each authentication and rejects partial responses, HTTP warnings and nonzero HTTP age, including on discovery. A caching proxy, throttling or a slow upstream can therefore interrupt service. The host discards each authorization snapshot after the request and rejects it at ten seconds or token expiry. Disable the account, remove group membership or remove the file permission at the source. Access ends when the corresponding provider read reflects the change. Directory propagation delay and races between independent provider reads remain possible.

The intended case is two non-owner editors of a work file. Microsoft [distinguishes the owner's full list from the subset visible to another caller](https://learn.microsoft.com/en-us/graph/api/driveitem-list-permissions?view=graph-rest-1.0). The adapter uses the returned permissions only for the current caller. It never treats that subset as the complete file ACL. Both editors must receive a supported permission response. Visible site groups or application entries also close access. This profile does not cover arbitrary document libraries.

The cell supports named `grantedToV2.user.id` entries with one recognized role, `read`, `write` or `owner`. All actions require write access. Every visible grantee must be reviewed. Links, invitations, expiring grants, group grants, unmapped entries, paging, missing fields, remote items and moved files close access. [Graph can omit inheritance information](https://learn.microsoft.com/en-us/graph/api/resources/permission?view=graph-rest-1.0). The adapter evaluates the returned effective named rights without inferring direct ownership, reconstructing a sharing hierarchy or importing sensitivity labels. A mandatory local marking requires `drive_cleared` alongside a workflow role. It applies to reads, the dependent view, actions and receipts.

Release checks the current reviewer, their source rights, local action authorization and the exact approved request again after staging the command. The requester is checked at proposal time. A later change to the requester's membership does not revoke the independent reviewer's rights. The host checks the pending command before claiming it and requires the claimed command to match. It checks freshness immediately before sending. Expiry during the claim stops the write and leaves the claim for reconciliation. The only external effect is a [conditional name update](https://learn.microsoft.com/en-us/graph/api/driveitem-update?view=graph-rest-1.0) with the original `If-Match` and the delegated token. The host checks access again before disclosing the result. A local `released` row records authorization only. The pending view omits it even when the external command is waiting for a retry. Before the first proposal the view has no backing record and the request is refused. The PATCH reply must identify the same file and parent, name the approved replacement and supply a changed ETag. Any tenant information it returns must agree. A separate GET explicitly selects the tenant, parent, file identity, name and ETag. Only a match with the reply can confirm delivery. An authorized retry checks the recorded result against the current file without resending the PATCH. A later change of version closes access to the old record, pending view and receipt.

SQLite and Graph do not commit atomically. After an interrupted claim, conditional failure, ambiguous response or restore fence, keep the cell closed to further writes. Preserve the journal and obtain authoritative provider audit evidence. A matching filename alone cannot establish delivery. This profile has no automated reconciliation, reissue or rollback. Do not clear the outbox or start a replacement cell to retry an unresolved command. Archive the stopped cell and its provider evidence for the customer's recovery process. A decision to authorize a new operation requires independent review after the old outcome has been resolved outside this profile.

## Rollback and restore

The provisioning transaction records a source-specific policy fingerprint in the existing pack seal as well as the enterprise source binding. The policy covers the reviewed configuration and compiled receipt. The dedicated host checks both values against the installation journal. Ordinary hosts that enforce the pack seal require a matching policy even if they predate the enterprise source check. Their normal pack policies use different fingerprint formats. A restore carries both bindings and fences pending commands.

To roll back, stop the Drive service and preserve its database, journal, configuration and backups separately. Stopping the service leaves completed file changes, existing consent and source permissions in place. Never hand these files to an ordinary host or an older binary. Resume only with a compatible dedicated host and the matching configuration and definitions. Always evaluate current permissions after restart. Never restore revoked access to resume a release. Keep the service stopped if compatibility or the outcome of an earlier release is uncertain. This profile has no migration for databases made by earlier experimental builds. It offers no protection against a reader that ignores pack seals or an operator with direct storage access.

## Interpreting a refusal

The API deliberately withholds provider responses and storage errors. Use the customer’s existing directory and file audit history plus the protected cell journal for diagnosis. Preserve the same reviewer, request body and key across retries. A refusal can occur after an external update, including when a final authorization check fails. Never infer that the file stayed unchanged from the HTTP status alone.

| Response | Operator action |
| --- | --- |
| `403 drive.denied` | Check the account, group mappings, assignment and named file rights. If those are current, check for provider throttling, unavailable upstreams or a local storage fault. |
| `503 drive.busy` | Wait for the active request to finish and retry the same operation. |
| `409 drive.changed` | Compare the current file, version and review against the approved request. Stop if they differ. |
| `409 drive.reconciliation_required` | Keep writes stopped. Resolve the outcome with authoritative evidence before considering any new operation. |

## Evidence boundary

The [native tests](../crates/norn-api/src/runtime/drive/tests.rs) generate temporary signing keys and use loopback discovery, key, token and Graph endpoints. They exercise the signed API token boundary, durable host, typed actions, outbox, conditional request and retry. A recovery fixture stages a release, records a synthetic dispatch result directly in the durable outbox and reopens the cell before consumption. It tests authority and version checks at recovery separately from the HTTP write test. Two tenant issuers share a test key, user ID, source identifiers and operation key. Each cell rejects the other issuer and retains its own record across restart. A separate restore case exercises the native restore fence, both bindings and the ordinary pack seal reopen check on the original and restored files. It calls the same reopen check as the prior ordinary host. It does not execute a historical binary. A scripted clock expires the authorization between the last check before claim and the first check after it. The test checks the durable claim, refusal on retry and absence of a provider write. The tests start at a synthetic signed API token. Interactive sign-in and consent occur outside this host. A local fixture models the selected resource assignment, provider responses and permission changes. The fixtures use synthetic data. No live tenant, SAML, SCIM, general ACL synchronization or cross-source derived output is covered.

Microsoft describes [file-level selected access](https://learn.microsoft.com/en-us/graph/permissions-selected-overview). The [permission listing](https://learn.microsoft.com/en-us/graph/api/driveitem-list-permissions?view=graph-rest-1.0) and [update](https://learn.microsoft.com/en-us/graph/api/driveitem-update?view=graph-rest-1.0) tables omit this scope. The tests assume both endpoints support the selected file. If the service denies a listing the operation stops. A failed update after the command is claimed requires reconciliation. Never add broader grants to work around a refusal.

Run the focused host cases with the native and view features enabled.

```sh
cargo nextest run --locked -p norn-api --features native,datafusion -E 'test(runtime::drive::tests::)'
```

To regenerate the test fixture from the same source the host compiles, run from the repository root with the matching CLI.

```sh
(cd crates/norn-cli/src/local/serve && norn compile drive.ts --org org_demo --env dev \
  --out ../../../../norn-api/tests/fixtures/drive.generated.json)
```
