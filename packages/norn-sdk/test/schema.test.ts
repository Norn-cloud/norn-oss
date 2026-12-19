import type {} from "../../../tools/norn-ts/fixtures/codegen/usage.ts"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { Effect, checkContract } from "../../../tools/norn-ts/test/property.ts"
import document from "../../../sdks/openapi/norn-api.legacy.openapi.json"
import type { Schemas } from "../src/legacy/index.ts"
import type { FileRoute, GetRoute, Operation, RouteCall } from "../src/client.ts"

type Require<T extends true> = T
type Law = Schemas["NornIrLawInterpretationIr"]
type Instance = Schemas["NornIrEffectiveLawInstance"]
type RecordRead = RouteCall<Operation<"/v1/objects/{type}/{id}", "get">>
type RunRead = RouteCall<Operation<"/v1/runs/{id}", "get">>
export type Contract = [
  Require<Law["role"] extends "law_interpretation" ? true : false>,
  Require<Law["sourceLayer"] extends { sha256: string } ? true : false>,
  Require<Instance extends { origin: unknown, bindings: unknown, paths: unknown } ? true : false>,
  Require<Extract<FileRoute, GetRoute> extends never ? true : false>,
  Require<"/v1/objects/{type}:export" extends FileRoute ? true : false>,
  Require<"/v1/nowhere" extends GetRoute ? false : true>,
  Require<RecordRead extends { path: { id: string, type: string } } ? true : false>,
  Require<{ orgId: string } extends RunRead["query"] ? false : true>,
]

const refs: string[] = []
const collect = (node: unknown): void => {
  if (typeof node !== "object" || node === null) return
  for (const [key, child] of Object.entries(node)) {
    if (key === "$ref" && typeof child === "string" && child.startsWith("#/")) refs.push(child)
    collect(child)
  }
}
collect(document)

test("every generated local schema reference resolves in the retained contract", () => Effect.runPromise(checkContract(
  "each local $ref names a defined node of the OpenAPI document",
  [...new Set(refs)].sort(),
  ref => Effect.sync(() => ref.slice(2).split("/").reduce<unknown>((target, token) =>
    typeof target === "object" && target !== null && Object.hasOwn(target, token) ? Reflect.get(target, token) : undefined, document)),
  (ref, target) => Effect.sync(() => assert.notEqual(target, undefined, ref)),
)))
