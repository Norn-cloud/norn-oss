import { expect, test } from "bun:test"
import { reviewBinding, reviewProjection, caseObject, caseView, openCase, decideCase, correctCase } from "../exact/review-binding.ts"
import { reviewChange } from "../exact/view-review.ts"

import { org, env, scope, ref, int, grants, pin, definitions, policyDefinition, decisionDefinition, schemas } from "./view-fixture.ts"

test("enables review only when scoped actions, inputs, grants, and maker-checker rules agree", () => {
  expect(reviewBinding(definitions(), org, env)).toBe(true)
  const other = {scope,ext:{access:{policyId:"other.access",grants:{},separationOfDuties:[]}}}
  expect(reviewBinding([other,...definitions()],org,env)).toBe(true)
  expect(reviewBinding([...definitions(),other],org,env)).toBe(true)
  expect(reviewBinding([policyDefinition(),...definitions()],org,env)).toBe(false)
})

test("rejects action and source input changes that no longer match the typed review contract", () => {
  const valid = definitions()
  const invalid = [
    valid.map(d => d.ext.access ? { ...d, scope: { ...scope, orgId: "other" } } : d),
    valid.map(d => d.ext.action?.contract.actionId === openCase
      ? { ...d, ext: { ...d.ext, action: { ...d.ext.action, access: "other.access" } } } : d),
    valid.map(d => d.ext.action?.contract.actionId === decideCase
      ? { ...d, ext: { ...d.ext, makerChecker: [] } } : d),
    valid.map(d => d.ext.action?.contract.actionId === decideCase
      ? { ...d, ext: { ...d.ext, action: { ...d.ext.action,
        contract: { ...d.ext.action.contract, bindings: [pin("other_case")] } } } } : d),
    valid.map(d => d.ext.action?.contract.actionId === decideCase
      ? { ...d, ext: { ...d.ext, action: { ...d.ext.action,
        inputSchema: { ...d.ext.action.inputSchema, expected_revision: ref } } } } : d),
    valid.map(d => d.ext.action?.contract.actionId === decideCase
      ? { ...d, ext: { ...d.ext, action: { ...d.ext.action,
        inputSchema: { ...d.ext.action.inputSchema, decision: { kind: "enum", values: ["confirmed"] } } } } } : d),
    valid.map(d => d.ext.action?.contract.actionId === openCase
      ? { ...d, ext: { ...d.ext, action: { ...d.ext.action,
        inputSchema: { ...d.ext.action.inputSchema, page_digests: { kind: "list", elem: ref, maxLen: 100 } } } } } : d),
    valid.map(d => d.ext.action?.contract.actionId === correctCase
      ? { ...d, ext: { ...d.ext, action: { ...d.ext.action,
        inputSchema: { ...d.ext.action.inputSchema,
          page_printed_totals_minor: { kind: "list", elem: int(0, 1000000000), maxLen: 99 } } } } } : d),
    valid.map(d => d.ext.action?.contract.actionId === correctCase
      ? { ...d, ext: { ...d.ext, action: { ...d.ext.action,
        contract: { ...d.ext.action.contract, bindings: d.ext.action.contract.bindings.slice(0, 2) } } } } : d),
    valid.map(d => d.ext.access ? { ...d, ext: { access: { ...d.ext.access, grants: {
      ...grants, report_reconciliation_reviewer: [decideCase, openCase],
    } } } } : d),
    valid.map(d => d.ext.access ? { ...d, ext: { access: { ...d.ext.access,
      separationOfDuties: [{ action: decideCase, actorFields: [], binding: "report_case",
        kind: "independentActor", resourceType: caseObject }],
    } } } : d),
    [...valid, decisionDefinition()],
    valid.filter(d => d.ext.action?.contract.actionId !== correctCase),
  ]
  for (const candidate of invalid) expect(reviewBinding(candidate, org, env)).toBe(false)
})

test("enables review only for direct, correctly typed case source fields", () => {
  const view = { id: caseView, from: caseObject, limit: 100, access: "report_reconciliation.access",
    orderBy: [{ column: "case_ref", direction: "asc" }, { column: "revision", direction: "desc" }], columns: Object.entries(schemas).map(([name,[schema,nullable]]) => ({
    name, kind: schema.kind, nullable: nullable ?? false, schema, source: { kind: "field", field: name },
  })) }
  expect(reviewProjection(view)).toBe(true)
  expect(reviewProjection({ ...view, orderBy: view.orderBy.slice(0, 1) })).toBe(false)
  expect(reviewProjection({ ...view, orderBy: [...view.orderBy].reverse() })).toBe(false)
  expect(reviewProjection({ ...view, access: "other.access" })).toBe(false)
  expect(reviewProjection({ ...view, limit: 1 })).toBe(false)
  expect(reviewProjection({ ...view, from: "other.Case" })).toBe(false)
  expect(reviewProjection({ ...view, columns: view.columns.slice(1) })).toBe(false)
  expect(reviewProjection({ ...view, columns: view.columns.map(c => c.name === "report_digest"
    ? { ...c, source: { kind: "unknown", field: "" } } : c) })).toBe(false)
  expect(reviewProjection({ ...view, columns: view.columns.map(c => c.name === "status"
    ? { ...c, kind: "text" } : c) })).toBe(false)
  expect(reviewProjection({ ...view, columns: view.columns.map(c => c.name === "status"
    ? { ...c, kind: "enum", schema: { kind: "enum", values: ["confirmed", "pending"] } } : c) })).toBe(false)
})

test("rejects malformed or contradictory review submissions before reading account state", async () => {
  let requests = 0
  const send = async () => { requests++; return Response.json({}) }
  expect(await reviewChange(send, "not-json", "user", "", "open", "{}"))
    .toMatchObject({ status: "unavailable" })
  expect(await reviewChange(send, "[]", "user", "", "open", "{}", "invalid-proof"))
    .toMatchObject({ status: "unavailable" })
  expect(await reviewChange(send, "[]", "user", "row-key", "open", "{}"))
    .toMatchObject({ status: "unavailable" })
  expect(await reviewChange(send, "[]", "user", "", "confirmed", ""))
    .toMatchObject({ status: "unavailable" })
  expect(requests).toBe(0)
})
