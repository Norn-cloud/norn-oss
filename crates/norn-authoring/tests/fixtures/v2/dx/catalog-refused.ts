import { Norn, T } from "@norn/authoring/v2"

export const ops = Norn.domain({ namespace: "ops", version: "1.0.0", scope: ["org", "environment"], access: "ops.admin" })
export const Person = Norn.object(ops, { name: "Person", implements: ["core.Person"], properties: { code: T.text({ maxBytes: 4 }) }, unique: [["code"]] })
export const Missing = Norn.object(ops, { name: "Missing", extends: Person, properties: {}, catalog: { tier: "master", action: "ops.save", rows: [{ key: "a", fields: {} }] } })
export const Wrong = Norn.object(ops, { name: "Wrong", extends: Person, properties: {}, catalog: { tier: "master", action: "ops.save", rows: [{ key: "a", fields: { code: "oversize" } }] } })
export const Twice = Norn.object(ops, { name: "Twice", extends: Person, properties: {}, catalog: { tier: "master", action: "ops.save", rows: [{ key: "a", fields: { code: "A" } }, { key: "a", fields: { code: "B" } }] } })
