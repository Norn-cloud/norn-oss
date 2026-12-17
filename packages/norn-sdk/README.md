# TypeScript SDK

[@norn/sdk reference](API.md)

The SDK ships erasable TypeScript source for Bun, Node with type stripping, and
bundlers such as Vite and esbuild. Regenerate its wire contract with
`norn openapi` and `bun run generate`.

- `@norn/sdk` provides the scoped HTTP client, resource methods, and governed results.
- `@norn/sdk/live` provides `LiveClient` and `liveSubscriptionIterable`.
- `@norn/sdk/performer` provides the worker registry and performer helpers.
- `@norn/sdk/effect` provides `createEffectNornClient(client)` for `Effect.gen` and
  `pipe`. The SDK requires the Effect v4 peer (`^4.2.0`).
- `@norn/sdk/schema` provides generated `components`, `paths`, and `Schemas` types.

## Client

`norn-ts codegen --ts <artifacts> [--base <artifacts>] --out FILE` emits a types-only
declaration for an admitted definition set. Use its `NornDefinitions` interface
with `createNornClient<NornDefinitions>({ baseUrl, scope, definitionsVersion })`
for typed action inputs and object fields, including in `client.scenarios`.
`createNornClient<ActionMap>(options)` and `createNornClient(options)` also work.
Use `--check` to detect drift in the committed declaration.

- Read records and pages with `client.objects.get(type, id)` and
  `client.objects.query(type, options)`. Records describe policy projections through
  `withheld` and `masked`.
- Read an admitted question with `client.questions.answer(name)` or evaluate
  a QuestionIR document once with `client.questions.evaluate(question)`.
- List pending decisions with `client.decisions.list()` and submit a choice with
  `client.decisions.decide(id, { choice, idempotencyKey })`.

Use `client.intent(actionId, input, { idempotencyKey, trace, definitionsVersion })`
to fix the body and key across retries. Omit the key to mint a new one. Client,
per-call, and `client.pinned(version)` pins refuse writes with `defs.stale` when
the cell has moved to other definitions. A catalog served from a different
version reads as `stale`. Run `norn dev` for an ephemeral loopback cell or `norn serve` for durable local hosting.

`client.call` validates `receipt | pending | refused` against the wire contract.
A missing or unreadable answer throws `NornUnavailable`, and a malformed success
throws `NornUnexpectedResponse`. Only a route that is absent (404) yields
`outcome: "not-applied"`. Other outcomes are unknown. Retry a write that may
have arrived with its original key. An abort before sending throws its cause.

## Routes and live reads

`client.get`, `client.post`, `client.put`, and `client.delete` take a route template
and typed path, query, and body members from generated `paths`. The client supplies
scope. `ExactDocument<T>` keeps protocol numbers such as versions and counts
numeric. Runtime numeric tokens and exact decimals retain their digits as text.

An HTTP route answers `document | refused`. A governed 404 participates in the
refused arm, while `route.not_found`, an unstructured 404, and a deployment with
no host bound throw `NornUnavailable` with `notServed`. Empty successes are allowed
only for the statuses in `EMPTY_SUCCESS`. `client.download` reads file routes as
bytes in their declared `FILE_MEDIA` types.

Upload a staging part and abort the stage with the typed route templates.

```ts
await client.put("/v1/definitions:stage/{stageId}/parts/{index}", {
  path: { stageId, index: 0 },
  body: { data: "part text" },
})
await client.delete("/v1/definitions:stage/{stageId}:abort", {
  path: { stageId },
})
```

A replay of the same part sets `duplicate` in the upload response.

Bytes use `dataBase64`.

Use `client.path(route, args)` to build the scoped path for a `norn.live.v1`
subscription. Live snapshots carry an exact JSON view and a checked refusal
for failing statuses. When reconnection stops, the client reports
`LIVE_UNAVAILABLE` to subscribers via `onRefused`.
