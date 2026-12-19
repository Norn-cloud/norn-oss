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
- `@norn/sdk/session`, `/telemetry`, and `/performer` keep their independent helpers.

The old `@norn/sdk/live` import moved to `@norn/sdk/legacy/live`. For a current
host, attach its supported live source to the transport. Selecting a legacy
client cannot add retired endpoints to a running cell.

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
