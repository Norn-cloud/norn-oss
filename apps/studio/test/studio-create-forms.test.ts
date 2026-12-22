import { expect, test } from "bun:test"
import { formDefaults, isRest } from "../exact/stable-name.ts"
import type { StudioPanel } from "../exact/studio-view.ts"
import { ruleHarness } from "./rule-harness.ts"

async function setup() {
  const studio = ruleHarness()
  await studio.run("apps", "+records", "create", { title: "Site requests", workflow: "approval" })
  await studio.run("ontology", "+", "save", { name: "Stock" }, "site-requests")
  await studio.run("ontology", "stock/object/+", "save", { title: "Parcel" }, "site-requests")
  return studio
}
const asked = (panel: StudioPanel) => panel.fields.filter((field) => !panel.terms.some((term) => term.id === field.key && isRest(term))).map((field) => field.key)
const typed = (panel: StudioPanel, values: Record<string, string>) =>
  formDefaults(panel.terms, panel.fields.map((field) => ({ ...field, value: values[field.key] ?? field.value })))
const shown = (panel: StudioPanel, values: Record<string, string> = {}) =>
  Object.fromEntries(Object.values(typed(panel, values)).flat().map((field) => [field.key, field.value]))

test("every create form asks for a name and at most two more things", async () => {
  const studio = await setup()
  const view = (section: string, item: string) => asked(studio.view(section, item, "site-requests"))
  try {
    expect(view("ontology", "+")).toEqual(["name"])
    expect(view("ontology", "stock/object/+")).toEqual(["title", "anchor"])
    expect(view("ontology", "stock/object/Parcel/field/+")).toEqual(["label", "kind"])
    expect(view("ontology", "stock/object/Parcel/link/+")).toEqual(["name", "target", "cardinality"])
    expect(view("ontology", "stock/object/Parcel/owned/+")).toEqual(["name", "of"])
    expect(view("ontology", "stock/object/Parcel/series/0")).toEqual(["prefix", "reset"])
    expect(view("ontology", "stock/setting/+")).toEqual(["key", "kind"])
    expect(view("model", "+")).toEqual(["label", "kind"])
    expect(view("apps", "+records")).toEqual(["title", "workflow"])
    expect(view("apps", "+object")).toEqual(["name", "workflow"])
    expect(view("transfer", "import")).toEqual(["importText", "title"])
    expect(view("transfer", "copy")).toEqual(["title"])
    expect(view("roles", "+")).toEqual(["label", "create", "edit"])
    expect(view("roles", "+company")).toEqual(["label"])
    expect(view("groups", "+")).toEqual(["label"])
    expect(view("blocks", "+").length).toBeLessThanOrEqual(5)
  } finally { studio.close() }
})

test("the line names every choice that is fixed after creation", async () => {
  const studio = await setup()
  const fixed = (section: string, item: string, values: Record<string, string> = {}) =>
    typed(studio.view(section, item, "site-requests"), values).fixed.map((field) => [field.key, field.value])
  try {
    expect(fixed("ontology", "+", { name: "Spare parts" })).toEqual([["namespace", "spare_parts"]])
    expect(fixed("ontology", "stock/object/+", { title: "Purchase order" })).toEqual([["name", "PurchaseOrder"], ["extends", ""]])
    expect(fixed("ontology", "stock/object/Parcel/field/+", { label: "Delivery date" })).toEqual([["name", "delivery_date"]])
    expect(fixed("apps", "+records", { title: "Site visits" })).toEqual([["id", "site-visits"], ["objectKey", "site_visits"]])
    expect(fixed("apps", "+records", { title: "Site visits", id: "visits" })).toEqual([["id", "visits"], ["objectKey", "site_visits"]])
  } finally { studio.close() }
})

test("a new domain starts with the narrowest reading access and the shown ID", async () => {
  const studio = await setup()
  try {
    const line = shown(studio.view("ontology", "+", "site-requests"), { name: "Spare parts" })
    expect([line.scope, line.readerRoles]).toEqual(["org,environment", ""])
    await studio.run("ontology", "+", "save", { name: "Spare parts" }, "site-requests")
    const project = studio.project(), domain = project.domains!.find((item) => item.namespace === line.namespace)!
    expect([domain.name, domain.scope, domain.readerRoles]).toEqual(["Spare parts", ["org", "environment"], ["spare_parts_reader"]])
    expect(project.duties.some((duty) => duty.id === "spare_parts_reader")).toBe(false)
    const again = await studio.run("ontology", "+", "save", { name: "Spare parts" }, "site-requests").then(() => undefined, (error) => error)
    expect([again.field, again.message]).toEqual(["name", "This name is already in use. Choose another one."])
    const typedId = await studio.run("ontology", "+", "save", { name: "Other parts", namespace: "spare_parts" }, "site-requests").then(() => undefined, (error) => error)
    expect([typedId.field, typedId.message]).toEqual(["namespace", "Another domain already uses this ID."])
  } finally { studio.close() }
})

test("a typed field keeps the name people wrote", async () => {
  const studio = await setup()
  const item = "stock/object/Parcel/field/+"
  try {
    await studio.run("ontology", item, "add", { label: "Delivery date", kind: "date" }, "site-requests")
    await studio.run("ontology", item, "add", { label: "تاريخ التسليم", kind: "date" }, "site-requests")
    const parcel = studio.project().domains![0]!.objects[0]!
    expect(parcel.fields[0]!.name).toBe("delivery_date")
    expect(parcel.presentation?.delivery_date).toBeUndefined()
    expect(parcel.fields[1]!.name).toMatch(/^k_[a-z0-9]+$/)
    expect(parcel.presentation?.[parcel.fields[1]!.name]).toEqual({ label: "تاريخ التسليم" })
    const refusal = async (values: Record<string, string>) => studio.run("ontology", item, "add", values, "site-requests").then(() => undefined, (error) => [error.field, error.message])
    expect(await refusal({ label: "" })).toEqual(["label", "Write the field name."])
    expect(await refusal({ label: "Delivery Date" })).toEqual(["label", "This name is already in use."])
  } finally { studio.close() }
})

test("relationships, rows and settings take a plain name and show objects by title", async () => {
  const studio = await setup()
  const field = (item: string, key: string) => studio.view("ontology", item, "site-requests").fields.find((entry) => entry.key === key)!
  const refusal = async (item: string, command: string, values: Record<string, string>) => studio.run("ontology", item, command, values, "site-requests").then(() => undefined, (error) => error.field)
  try {
    const target = field("stock/object/Parcel/link/+", "target")
    expect(target.options).toEqual([{ id: "stock.Parcel", label: "Parcel" }])
    expect(field("stock/object/Parcel/owned/+", "of").options).toEqual(target.options)
    await studio.run("ontology", "stock/object/Parcel/link/+", "create", { name: "Return parcel" }, "site-requests")
    await studio.run("ontology", "stock/object/Parcel/owned/+", "create", { name: "Packed lines" }, "site-requests")
    await studio.run("ontology", "stock/setting/+", "add", { key: "Handling days", kind: "int" }, "site-requests")
    const domain = studio.project().domains![0]!, parcel = domain.objects[0]!
    expect([parcel.links[0]!.name, parcel.ownedRows[0]!.name, domain.settings[0]!.key]).toEqual(["return_parcel", "packed_lines", "handling_days"])
    expect(domain.settings[0]!.effectiveFrom).toBe(new Date().toISOString().slice(0, 10))
    expect(await refusal("stock/object/Parcel/link/+", "create", { name: "" })).toBe("name")
    expect(await refusal("stock/object/Parcel/link/+", "create", { name: "Return parcel" })).toBe("name")
    expect(await refusal("stock/setting/+", "add", { key: "", kind: "int" })).toBe("key")
  } finally { studio.close() }
})

test("a name that is taken is refused on the name, not on the ID made from it", async () => {
  const studio = await setup()
  const refusal = async (section: string, item: string, command: string, values: Record<string, string>) =>
    studio.run(section, item, command, values, "site-requests").then(() => undefined, (error) => error.field)
  try {
    expect(await refusal("apps", "+records", "create", { title: "Site requests" })).toBe("title")
    expect(await refusal("apps", "+records", "create", { title: "Site visits", objectKey: "site_requests" })).toBe("objectKey")
    expect(await refusal("apps", "+object", "create", { name: "Site requests" })).toBe("name")
    expect(await refusal("transfer", "copy", "import", { title: "Site requests" })).toBe("title")
    await studio.run("roles", "+company", "create-duty", { label: "Night shift" }, "site-requests")
    expect(await refusal("roles", "+company", "create-duty", { label: "Night shift" })).toBe("label")
    expect(await refusal("roles", "+", "save", { label: "Editor" })).toBe("label")
  } finally { studio.close() }
})
