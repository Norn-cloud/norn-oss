import { describe, expect, test } from "bun:test"
import { actionSummary } from "./studio-action-overview.ts"
import { actionSpec, actionSource } from "./studio-actions.ts"
import type { DraftDeclaration, DraftDomain } from "../exact/studio-schema.ts"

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
  test("preserves refusal priority and shows the granted role and maker check", () => {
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
        readerRoles: ["observer"],
        declarations: [
          approve,
          {
            ...declaration("separation", "independent", {
              rule: "independentActor",
              binding: "request",
              actorFields: ["initial_reviewer", "witness"],
            }),
            owner: "sample.approve",
          },
          ...["wrong_stage", "too_large"].map((code) =>
            declaration("refusal", code, { status: "precondition", message: "", payload: [] }),
          ),
          {
            ...declaration("lifecycle", "flow", {
              initial: "new",
              states: ["new", "approved"],
              transitions: [{ from: "new", to: "approved", action: "approve", refusal: "wrong_stage", guardOrder }],
            }),
            owner: "Request",
          },
          declaration("policy", "other", {
            label: "Other policy",
            readers: [],
            grants: [{ role: "observer", action: "sample.approve" }],
            reveal: [],
            declassify: [],
          }),
          declaration("policy", "access", {
            label: "Reviews",
            readers: ["observer"],
            grants: [{ role: "inspector", action: "sample.approve" }],
            reveal: [],
            declassify: [],
          }),
          {
            ...declaration("separation", "maker", { rule: "makerChecker", requesterField: "opened_by" }),
            owner: "sample.approve",
          },
        ],
      }
      const source = actionSource(draft, approve)
      const refusals = [...source.matchAll(/Norn[.]refuseIf.*?domain0_refusal_([a-z_]+)/g)].map((m) => m[1])
      expect(refusals).toEqual(guardOrder === "before" ? ["wrong_stage", "too_large"] : ["too_large", "wrong_stage"])
      const ordered = actionSource(draft, {
        ...approve,
        spec: { ...approve.spec, refusalOrder: ["too_large", "wrong_stage"] },
      })
      expect(ordered).toContain("refusal: [domain0_refusal_too_large, domain0_refusal_wrong_stage]")
      expect([...ordered.matchAll(/Norn[.]refuseIf.*?domain0_refusal_([a-z_]+)/g)].map((m) => m[1])).toEqual(refusals)
      const project = {
        domains: [draft],
        duties: [{ id: "inspector", label: "Quality reviewer" }],
        apps: [],
        objects: [],
        assignments: [],
      }
      const summary = actionSummary(project, draft, actionSpec(approve), approve.id, false)
      expect(summary).toContain("Available to Quality reviewer")
      expect(summary).not.toContain("Observer")
      expect(summary).toContain("a different person from Opened by")
      expect(summary).toContain("Initial reviewer, Witness on Request")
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
