# TypeScript SDK

[@norn/sdk reference](API.md)

The default package entry points are thin source exports of the canonical v2
client from `@norn/authoring/client` and Effect helpers from
`@norn/authoring/client/effect`. This private monorepo package shares the same
implementation for actions, reads and reviews.

- `@norn/sdk` exposes the typed action, object, view, review, and transport helpers.
- `@norn/sdk/effect` exposes the canonical Effect integration.
- `@norn/sdk/schema` exposes the current native HTTP OpenAPI `components` and `paths`.
- `@norn/sdk/legacy` preserves the previous v1 SDK, route helpers, questions,
  decisions, scenarios, and v1 action methods for explicit migration.
- `@norn/sdk/legacy/effect`, `/legacy/live`, and `/legacy/schema` preserve the
  corresponding previous entry points and generated wire types.
- `@norn/sdk/telemetry` and `/performer` keep their independent helpers.

Use `LiveClient` from `@norn/sdk` or the focused `@norn/sdk/live` entry point as
the transport’s live source. To require `norn.live.v2`, supply a `connect` function
that offers only `LIVE_CHANGES_PROTOCOL`. The legacy entry point also exports
the async iterable adapter.

## Current client

Use the generated definitions client and canonical transport from
`@norn/authoring/client`. The default client submits and preflights through the
native `/v2/actions/*` host routes and reads objects and views through the
native `/v1` routes. It exposes typed `check`, `prepare`, `submit`, `list`, and
`view` methods. Questions, decisions, scenarios, and the old `/v1/actions`
catalog/call methods are not part of this default API because the native host
does not dispatch those routes.

```ts
import { actionCaller, createHttpTransport, createNornClient } from "@norn/sdk"

const transport = createHttpTransport({ baseUrl, orgId, environmentId, headers })
const client = createNornClient(transport)
const action = actionCaller("sample.allocate", ids, input)
const checked = await client.check(action, call)
```

The canonical action client requires definitions generated from the admitted
model. It preserves v2 preflight, intent, idempotency, review, and receipt
semantics. For its full API and code generation, use the
[`@norn/authoring` client documentation](../../tools/norn-ts/README.md).

## Compare a proposed change

Use `compareImpact` with two runs over authorized, versioned inputs. Provide the key, input version, action and decision for each observation. Allowed and unchanged records carry disclosed scalar fields. Use `{ origin: "unavailable" }` if you cannot establish complete access to both selections, including markings. A declared example and an authenticated cell read have different origins. The helper does no reads or writes and cannot authenticate caller-supplied values.

The result includes field differences, key conflicts and exact integer totals encoded as strings. Totals exclude conflicting keys on both sides. A projection maps a record field to an outbound property. Only changed properties of allowed candidates appear in the proposed update mask. There is no dispatch or implied deletion. Use `compareCapabilities` with the admitted role and capability pairs for each revision.

To bind a review on the native host, send the candidate artifacts, `expectedVersion` and `impactContext` to `POST /v1/cell/definitions:plan`. The context is a lowercase SHA-256 digest of the reviewer's external inputs, including the draft, policy revision, input versions and relevant clock. Use lossless canonical encoding. Keep the opaque `impactSnapshot` in the same scope and session. Reviewed plans omit `checkedObjects`. Repeat the plan with `expectedSnapshot` after reading evidence and compare the results. At publication, recheck access and external inputs, then send the same request including both pins to `POST /v1/cell/definitions:apply`. A stale response requires a fresh review. Stop if the snapshot is unavailable. The host cannot independently validate external inputs and the snapshot grants no access.

## Legacy migration

Existing consumers of the former client can migrate imports explicitly:

```ts
import { createNornClient } from "@norn/sdk/legacy"
import { createEffectNornClient } from "@norn/sdk/legacy/effect"
import type { paths, components } from "@norn/sdk/legacy/schema"
```

Legacy methods retain their prior types and behavior for consumers still using
an older compatible host. They are opt-in and may receive `route.not_found`
from current native hosts. Migrate action execution to the canonical v2 client;
there is no native replacement for the legacy action catalog endpoint.

`norn openapi` generates the default contract at
`sdks/openapi/norn-api.openapi.json`. The previous 74-path contract is retained
at `sdks/openapi/norn-api.legacy.openapi.json`.
