import { describe, expect, test } from "bun:test"
import { actionOverview } from "./studio-action-overview.ts"
import { actionScope, actionSpec, actionSource } from "./studio-actions.ts"
import type { DraftDeclaration, DraftDomain } from "../exact/studio-schema.ts"
import { projectOf } from "./studio-ontology.ts"

const domain: DraftDomain = {
  namespace: "sample",
  version: "2",
  scope: ["workspace"],
  access: "open",
  objects: [
    {
      name: "Request",
      fields: [
        { name: "status", type: { kind: "text", maxBytes: 32 } },
        { name: "total", type: { kind: "decimal", scale: 2, lo: "0", hi: "1000" } },
      ],
      links: [],
      implements: [],
      unique: [],
      ownedRows: [],
    },
  ],
  interfaces: [],
  settings: [],
  declarations: [],
}
const declaration = (kind: string, id: string, spec: DraftDeclaration["spec"]): DraftDeclaration => ({ kind, id, spec })

describe("action declarations", () => {
  test("lowers multiple bindings, writes and named refusals", () => {
    domain.declarations = [
      declaration("refusal", "too_large", { status: "precondition", message: "Reduce total", payload: [] }),
    ]
    const source = actionSource(
      domain,
      declaration("action", "approve_request", {
        bindings: [
          { name: "request", object: "Request", mode: "pin" },
          { name: "result", object: "Request", mode: "produce" },
        ],
        commands: [],
        inputs: [],
        writes: [{ binding: "result", property: "status", expression: { op: "text", args: ["approved"] } }],
        guards: [{ refusal: "too_large", payload: {}, expression: { op: "bool", args: [false] } }],
        links: [],
        ownedRows: [],
        timers: [],
        transfers: [],
      }),
    )
    expect(source).toContain('pins: { "request": object0 }')
    expect(source).toContain('produces: { "result": object0 }')
    expect(source).toContain("Norn.refuseIf(E.bool(false), domain0_refusal_too_large)")
    expect(source).toContain('"status": "approved"')
  })
  test("keeps the declared check order and names who may act from the domain readers", () => {
    const approve = declaration("action", "approve", {
      bindings: [{ name: "request", object: "Request", mode: "pin" }],
      commands: [],
      inputs: [],
      writes: [],
      links: [],
      ownedRows: [],
      timers: [],
      transfers: [],
      guards: [{ refusal: "too_large", payload: {}, expression: { op: "bool", args: [false] } }],
    })
    for (const guardOrder of ["before", "after"]) {
      const draft: DraftDomain = {
        ...domain,
        access: "sample.access",
        readerRoles: ["observer", "inspector"],
        declarations: [
          approve,
          ...["wrong_stage", "too_large"].map((code) =>
            declaration("refusal", code, { status: "precondition", message: "Wait", payload: [] }),
          ),
          {
            ...declaration("lifecycle", "flow", {
              initial: "new",
              states: ["new", "approved"],
              transitions: [{ from: "new", to: "approved", action: "approve", refusal: "wrong_stage", guardOrder }],
            }),
            owner: "Request",
          },
        ],
      }
      const fired = (source: string) => [...source.matchAll(/Norn[.]refuseIf.*?domain0_refusal_([a-z_]+)/g)].map((m) => m[1])
      const refusals = fired(actionSource(draft, approve))
      expect(refusals).toEqual(guardOrder === "before" ? ["wrong_stage", "too_large"] : ["too_large", "wrong_stage"])
      const ordered = actionSource(draft, {
        ...approve,
        spec: { ...approve.spec, refusalOrder: ["too_large", "wrong_stage"] },
      })
      expect(ordered).toContain("refusal: [domain0_refusal_too_large, domain0_refusal_wrong_stage]")
      expect(fired(ordered)).toEqual(refusals)
      const project = projectOf([])
      project.domains = [draft]
      project.duties.push({ id: "inspector", label: "Quality reviewer" }, { id: "observer", label: "Observer" })
      const spec = actionSpec(approve)
      const checks = actionOverview(project, draft, spec, approve, actionScope(draft, spec)).checks
      expect(checks.map((check) => check.id)).toEqual(
        guardOrder === "before" ? ["who", "stage:request", "guard:0"] : ["who", "guard:0", "stage:request"],
      )
      expect(checks[0]?.requirement.en).toBe("Observer, Quality reviewer")
    }
  })
  test("lowers refusal with stable code and supported status", () => {
    expect(
      actionSource(domain, declaration("refusal", "not_ready", { status: "conflict", message: "Wait", payload: [] })),
    ).toContain('Norn.refusal(domain0, { code: "not_ready", status: "conflict", payload: {  } })')
  })
  test("fails closed on malformed declaration names", () => {
    expect(() => actionSource(domain, declaration("action", "not a key", {}))).toThrow()
  })
})
