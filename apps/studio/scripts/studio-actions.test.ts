import { describe, expect, test } from "bun:test"
import { actionSummary } from "./studio-action-overview.ts"
import { actionSpec, actionSource } from "./studio-actions.ts"
import type { DraftDeclaration, DraftDomain } from "../exact/studio-schema.ts"
import { projectOf } from "./studio-ontology.ts"
import { definitionsDir, typedAccess } from "../test/typed-access-fixture.ts"

const domain: DraftDomain = {
  namespace: "sample",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "open",
  objects: [
    {
      name: "Request",
      fields: [
        { name: "id", type: { kind: "text", maxBytes: 120 } },
        { name: "code", type: { kind: "text", maxBytes: 120 } },
        { name: "status", type: { kind: "text", maxBytes: 32 } },
        { name: "total", type: { kind: "decimal", scale: 2, lo: "0", hi: "1000" } },
        ...["opened_by", "initial_reviewer", "witness"].map((name) => ({ name, type: { kind: "text" as const, maxBytes: 120 } })),
      ],
      links: [],
      implements: ["canon.Catalog"],
      unique: [["code"]],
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
        objects: domain.objects.map((object) => ({ ...object, fields: object.fields.filter((field) => field.name !== "status") })),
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
            readers: ["outsider"],
            grants: [],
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
      const project = projectOf([])
      project.domains = [draft]
      project.duties.push(
        { id: "inspector", label: "Quality reviewer" },
        { id: "observer", label: "Observer" },
        { id: "outsider", label: "Outsider" },
      )
      const summary = actionSummary(project, definitionsDir, draft, actionSpec(approve), approve.id, false)
      expect(summary).toContain("Available to Observer (member), Quality reviewer.")
      expect(summary).toContain("a different person from Opened by")
      expect(summary).toContain("Initial reviewer, Witness on Request")
    }
  }, 60_000)
  test("the overview of a typed action lists its policy members and a conditional grantee from the compiled relation", () => {
    const project = typedAccess()
    const draft = project.domains![0]!
    const approve = draft.declarations.find((item) => item.id === "approve")!
    const ship = draft.declarations.find((item) => item.id === "ship")!
    expect(actionSummary(project, definitionsDir, draft, actionSpec(approve), "approve", false))
      .toStartWith("Available to Clerk (member), Auditor when code = open.")
    expect(actionSummary(project, definitionsDir, draft, actionSpec(ship), "ship", false)).toStartWith("Available to Clerk (member).")
    expect(actionSummary(project, definitionsDir, draft, actionSpec(approve), "approve", true))
      .toStartWith("متاح لـ Clerk (عضو)، Auditor عندما code = open.")
  }, 60_000)
  test("lowers refusal with stable code and supported status", () => {
    expect(
      actionSource(domain, declaration("refusal", "not_ready", { status: "conflict", message: "Wait", payload: [] })),
    ).toContain('Norn.refusal(domain0, { code: "not_ready", status: "conflict", payload: {  } })')
  })
  test("fails closed on malformed declaration names", () => {
    expect(() => actionSource(domain, declaration("action", "not a key", {}))).toThrow()
  })
})
