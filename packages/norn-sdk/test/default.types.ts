import { actionCaller, createHttpTransport, createNornClient, objectDecoder, objectIdOf } from "../src/index.ts"
import { actionStates, NornActions } from "../src/effect.ts"
import type { NornClient } from "../src/index.ts"
import type { paths } from "../src/schema.ts"

type Require<T extends true> = T
type Absent<T, K extends PropertyKey> = K extends keyof T ? false : true
type Present<T, K extends PropertyKey> = K extends keyof T ? true : false
type Lineage = paths["/v1/objects/{type}/{id}/lineage"]["get"]
type HistoryItem = Lineage["responses"][200]["content"]["application/json"]["versions"][number]
export type DefaultApi = [
  Require<Absent<Lineage["parameters"]["query"], "version">>,
  Require<Lineage["parameters"]["query"] extends { orgId: string; environmentId: string } ? true : false>,
  Require<HistoryItem extends { version: number; changedProperties: string[] } ? true : false>,
  Require<Present<HistoryItem, "reportedSource">>,
  Require<Absent<HistoryItem, "values">>,
  Require<Present<NornClient, "check">>, Require<Present<NornClient, "submit">>, Require<Present<NornClient, "view">>,
  Require<Absent<NornClient, "call">>, Require<Absent<NornClient, "listActions">>, Require<Absent<NornClient, "scenarios">>,
  Require<Absent<NornClient, "questions">>, Require<Absent<NornClient, "decisions">>,
  Require<"/v1/views/{viewId}/decision" extends keyof paths ? true : false>,
  Require<"/v1/actions" extends keyof paths ? false : true>,
  Require<"/v1/scenarios:fork" extends keyof paths ? false : true>,
]
const transport = createHttpTransport({ baseUrl: "http://localhost:10800", orgId: "org", environmentId: "dev" })
const client = createNornClient(transport)
type Call = { readonly ids: Record<never, never>; readonly input: { readonly value: string } }
const action = actionCaller<Call, { readonly ok: boolean }, "sample.run">("sample.run", {}, { value: { kind: "text", maxBytes: 32 } })
const call: Call = { ids: {}, input: { value: "ok" } }
void client.check(action, call)
const prepared = client.prepare(action, call)
if (prepared.ok) void client.submit(action, prepared.intent.intentId, call)
void objectDecoder("sample.Record", { value: { kind: "text", maxBytes: 32 } })
void objectIdOf("sample.Record")
void [actionStates, NornActions]
