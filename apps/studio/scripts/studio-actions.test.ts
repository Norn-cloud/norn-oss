import { describe, expect, test } from "bun:test"
import { actionSource } from "./studio-actions.ts"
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
  test("lowers refusal with stable code and supported status", () => {
    expect(
      actionSource(domain, declaration("refusal", "not_ready", { status: "conflict", message: "Wait", payload: [] })),
    ).toContain('Norn.refusal(domain0, { code: "not_ready", status: "conflict", payload: {  } })')
  })
  test("fails closed on malformed declaration names", () => {
    expect(() => actionSource(domain, declaration("action", "not a key", {}))).toThrow()
  })
})
