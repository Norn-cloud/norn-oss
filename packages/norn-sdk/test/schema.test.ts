import type {} from "../../../tools/norn-ts/fixtures/codegen/usage.ts"
import { test } from "bun:test"
import assert from "node:assert/strict"
import document from "../../../sdks/openapi/norn-api.openapi.json"
import type { Schemas } from "../src/index.ts"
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

test("every generated local schema reference resolves in the retained contract", () => {
  const value: unknown = document
  function walk(node: unknown): void {
    if (typeof node !== "object" || node === null) return
    if (Array.isArray(node)) { node.forEach(walk); return }
    for (const [key, child] of Object.entries(node)) {
      if (key === "$ref" && typeof child === "string" && child.startsWith("#/")) {
        let target: unknown = value
        for (const token of child.slice(2).split("/")) {
          if (typeof target !== "object" || target === null || !(token in target)) throw new Error(`unresolved schema reference ${child}`)
          target = Reflect.get(target, token)
        }
        assert.notEqual(target, undefined)
      }
      walk(child)
    }
  }
  walk(value)
})
