import { expect, test } from "bun:test"
import { readSecurity } from "../exact/security-model.ts"
import type { DraftDeclaration } from "../exact/studio-schema.ts"
import { domainProgram } from "../scripts/domain-source.ts"
import { typedSecurity } from "../scripts/security-source.ts"
import { actionSource } from "../scripts/studio-actions.ts"
import { projectOf } from "../scripts/studio-ontology.ts"
import { compileSource } from "./native-compile.ts"

function fixture() {
  const project = projectOf([])
  project.duties.push({ id: "clerk", label: "Clerk" })
  const action = (id: string): DraftDeclaration => ({
    kind: "action",
    id,
    spec: {
      inputs: [],
      commands: [],
      bindings: [{ name: "parcel", mode: "pin", object: "Parcel" }],
      writes: [],
      links: [],
      guards: [],
      ownedRows: [],
      timers: [],
      transfers: [],
    },
  })
  const marking = (id: string, field: string, confidentialOutcomes: string[]): DraftDeclaration => ({
    kind: "marking",
    id,
    spec: {
      label: id,
      severity: "high",
      mask: { kind: "redacted" },
      fields: [{ object: "Parcel", field }],
      confidentialOutcomes,
    },
  })
  project.domains = [
    {
      namespace: "shipping",
      version: "1.0.0",
      scope: ["org", "environment"],
      access: "shipping.reader",
      readerRoles: ["clerk"],
      objects: [
        {
          name: "Parcel",
          implements: ["core.Process"],
          fields: ["code", "note"].map((name) => ({ name, type: { kind: "text", maxBytes: 64 } })),
          links: [],
          ownedRows: [],
          unique: [],
        },
      ],
      settings: [],
      interfaces: [],
      declarations: [
        action("inspect"),
        action("accept"),
        action("open"),
        marking("serial", "code", ["shipping.inspect", "shipping.accept"]),
        marking("private_note", "note", ["shipping.inspect"]),
      ],
    },
  ]
  return typedSecurity(project, project.domains, readSecurity(project)).domains
}

test("typed action outcomes match independently authored actions byte for byte", () => {
  const target = compileSource(`import {Norn,T} from "@norn/authoring/v2"
export const domain=Norn.domain({namespace:"shipping",version:"1.0.0",scope:["org","environment"],access:"shipping.reader"})
export const policy=Norn.access(domain,{id:"reader",roles:["clerk"]})
export const parcel=Norn.object(domain,{name:"Parcel",implements:["core.Process"],properties:{code:T.protected("shipping.serial",T.text({maxBytes:64})),note:T.protected("shipping.private_note",T.text({maxBytes:64}))}})
export const inspect=Norn.action(domain,{id:"inspect",pins:{parcel},confidentialOutcome:["shipping.serial","shipping.private_note"],decide:(ctx)=>({})})
export const accept=Norn.action(domain,{id:"accept",pins:{parcel},confidentialOutcome:["shipping.serial"],decide:(ctx)=>({})})
export const open=Norn.action(domain,{id:"open",pins:{parcel},decide:(ctx)=>({})})
`)
  const built = compileSource(domainProgram(fixture()))
  const expected = {
    inspect: ["shipping.serial", "shipping.private_note"],
    accept: ["shipping.serial"],
    open: undefined,
  }
  for (const [id, marks] of Object.entries(expected)) {
    const key = "shipping." + id + ".action"
    const original = target.find((a) => a.artifactId === key)
    expect(original).toBeDefined()
    const extensions = original!.payload.extensions as Record<string, { action: { confidentialOutcome?: string[] } }>
    expect(extensions["norn.v2/1.0.0"]!.action.confidentialOutcome).toEqual(marks)
    expect(JSON.stringify(built.find((a) => a.artifactId === key))).toBe(JSON.stringify(original))
  }
}, 60000)

test("typed actions cannot invent a marking or attach one to a missing action", () => {
  const domain = fixture()[0]!
  const action = domain.declarations[0]!
  expect(() =>
    actionSource(domain, { ...action, spec: { ...action.spec, confidentialOutcome: ["shipping.undeclared"] } }),
  ).toThrow()
  expect(() => actionSource(domain, action, new Map([[action.id, ["shipping.undeclared"]]]))).toThrow(
    "Unknown confidential outcome marking",
  )
  const mark = domain.declarations.find((d) => d.kind === "marking")!
  mark.spec.confidentialOutcomes = ["shipping.missing"]
  expect(() => domainProgram([domain])).toThrow("Unknown action")
  mark.id = "undeclared"
  expect(() => domainProgram([domain])).toThrow("declared field marking")
})
