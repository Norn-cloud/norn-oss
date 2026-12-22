import assert from "node:assert/strict"
import type { AppDesign, AppField } from "../exact/blueprint.ts"
import type { GeneratedField, GeneratedObject, MemberModel } from "../exact/generated-model.ts"
import { currencyKey, fieldEntry, fieldParts, linkKey } from "../exact/record-fields.ts"
import { recordModel, recordPage, recordsAdapter } from "../exact/records.ts"
import { detailedDesk } from "../exact/work-generated.ts"
import type { CellRow, WorkContext } from "../exact/work-items.ts"

const seed = Number(process.env.SEED ?? 1)
let state = seed >>> 0
const random = (below: number) => {
  state = Math.imul(state, 1664525) + 1013904223 >>> 0
  return Math.floor(state / 0x100000000 * below)
}
const names = ["alpha", "beta", "gamma"] as const

function design(id: string, fields: AppField[], steps: boolean): AppDesign {
  return { id, source: "company_" + id, name: id, title: id.toUpperCase(), space: "Checks", kind: "records", size: 12, accent: "indigo", pipeline: null, destinations: {},
    bindings: { editor: "company_" + id + "_editor" },
    model: { fields, roles: [{ key: "editor", label: "Editor", create: true, edit: true }], rules: [], initial: "draft",
      steps: steps ? [{ key: "submit", label: "Submit", from: "draft", to: "done", role: "editor", independent: false }] : [] } }
}

function served(app: AppDesign): GeneratedObject {
  const plain = (key: string, kind: "text" | "decimal" | "currency" | "list"): GeneratedField => ({ key, label: "Raw " + key, entryLabel: "", marking: "", revealable: false, tones: {}, values: {}, person: false, technical: false, money: null,
    type: kind === "list" ? { kind, item: { kind: "text" } } as GeneratedField["type"] : { kind } as GeneratedField["type"] })
  const fields = app.model.fields.flatMap(field => fieldParts(field).map(part => ({ ...plain(part.name, part.kind as "text"), ...field.kind === "money" && part.kind === "decimal" ? { money: { currency: currencyKey(field), via: null } } : {} })))
  return { type: app.source + ".Record", domain: app.source, label: "Record", plural: "Records", fields: [plain("id", "text"), plain("label", "text"), plain("stage", "text"), plain("created_by", "text"), ...fields],
    key: ["id"], keys: [["id"]], title: "name", columns: ["name"], sort: null, dated: [], primary: "", icon: "", sign: "", desk: app.id, group: "", consumption: "", entry: null, lifecycle: null,
    links: app.model.fields.flatMap(field => field.kind === "link" ? [{ name: field.key, label: "Raw link", target: field.target + ".Record", many: !!field.many }] : []),
    measures: [], path: app.model.steps.length ? { property: "stage", starts: ["draft"], moves: [{ from: "draft", to: "done", back: false }] } as GeneratedObject["path"] : null, traces: [],
    detail: { lead: "", visual: "", facts: [], icons: {}, trend: null, made: [], stamped: [] } }
}

let pointed = 0
for (let round = 0; round < 200; round++) {
  const apps = names.map(id => design(id, [{ key: "name", label: "Name", kind: "text", required: true }, { key: "cost", label: "Cost", kind: "money", required: false }, { key: "owner", label: "Owner", kind: "person", required: false },
    ...Array.from({ length: random(3) }, (_, at): AppField => ({ key: "link_" + at, label: "Link " + at, kind: "link", required: false, target: "company_" + names[random(names.length)]!, ...random(2) ? { many: true } : {} }))], !!random(2)))
  const ids = new Map(apps.map(app => [app.source, Array.from({ length: 1 + random(5) }, (_, at) => app.id.toUpperCase() + "-" + (at + 1))]))
  const wants = new Map<string, Set<string>>(), told = (key: string) => wants.get(key) ?? wants.set(key, new Set()).get(key)!
  const rows = new Map(apps.map(app => [app.source + ".Record", ids.get(app.source)!.map((id): CellRow => {
    const values: Record<string, unknown> = { id, label: "Name " + id, stage: "draft", created_by: "user:ana", name: "Name " + id, cost: "12", cost_currency: "EUR" }
    for (const field of app.model.fields) if (field.kind === "link") {
      const targets = ids.get(field.target!)!, chosen = targets.filter(() => !random(3)).slice(0, field.many ? targets.length : 1)
      Object.assign(values, fieldEntry(field, chosen.join(",")))
      for (const target of chosen) told(target).add(app.id + "/" + field.key + "/" + id)
    }
    return { id, version: 1, values } as CellRow
  })]))
  const model = recordModel({ format: "norn-member-model/1", revision: "1", objects: apps.map(served), actions: [], currencies: ["EUR"], locales: [], decisions: [], budgets: [],
    domains: apps.map(app => ({ id: app.source, label: app.id, objects: [app.source + ".Record"] })) } satisfies MemberModel, apps)
  for (const app of apps) {
    const object = model.objects.find(item => item.type === app.source + ".Record")!
    for (const field of app.model.fields) assert.equal(object.fields.find(item => item.key === (field.kind === "link" ? linkKey(field) : field.key))!.label, field.label, "a field keeps the name its app gives it")
    const desk = detailedDesk(model, recordPage(app, "0".repeat(64)), recordsAdapter(app)), allowed = new Set([app.source + ".Record", ...desk.reads ?? []])
    const context: WorkContext = { actor: "user:ana", roles: ["company_" + app.id + "_editor"], practice: true, people: async () => ({ owner: [{ id: "user:ana", name: "Ana" }, { id: "user:ben", name: "Ben" }] }), read: async type => {
      assert.ok(allowed.has(type), "a page reads " + type + " without declaring it")
      return rows.get(type) ?? []
    } }
    const list = await desk.load(context)
    for (const offer of [...list.offers, ...list.rows.flatMap(item => item.offers)]) for (const field of offer.fields ?? []) if (field.key === "owner")
      assert.deepEqual(field.options?.map(option => option.id), ["user:ana", "user:ben"], "a form offers the people the workspace gives it")
    for (const item of list.rows) {
      const layers = await item.layers!()
      const found = layers.linked.flatMap(group => [...group.items, ...group.more].map(line => group.page + "/" + group.label + "/" + line.id))
      const expected = [...told(item.id)].map(key => {
        const [from, field, id] = key.split("/"), source = apps.find(other => other.id === from)!
        const again = source.model.fields.filter(other => other.kind === "link" && other.target === app.source).length > 1
        return from + "/" + source.title + (again ? " · " + source.model.fields.find(other => other.key === field)!.label : "") + "/" + id
      })
      assert.deepEqual(found.sort(), expected.sort(), "the other side shows exactly the records that point here " + JSON.stringify({ seed, round, id: item.id }))
      const row = rows.get(app.source + ".Record")!.find(entry => entry.id === item.id)!
      const shown = [...(item.related ?? []).flatMap(group => group.items.map(entry => group.id + "/" + entry.id)),
        ...(item.groups ?? []).flatMap(group => group.values).flatMap(value => value.linkId ? [value.id.replace(/_ref$/, "") + "/" + value.linkId] : [])]
      const held = app.model.fields.flatMap(field => field.kind === "link" ? [row.values[linkKey(field)]].flat().filter(Boolean).map(id => field.key + "/" + id) : [])
      assert.deepEqual(shown.sort(), held.sort(), "every record this one links to can be opened from it")
      pointed += found.length
    }
  }
}
assert.ok(pointed > 500, "few sampled records were linked")
console.log(`Linked record checks passed: ${pointed} sampled links seen from the other side, each once (seed ${seed}).`)
