import { expect, test } from "bun:test"
import type { StudioPanel } from "../exact/studio-view.ts"
import { answers, answerTypes, askEngine, explainBlocker, metricFor, type AnswerReport } from "./studio-answers.ts"
import { form } from "./studio-form.ts"
import { makeDesign } from "./studio-project.ts"
import { projectOf } from "./studio-ontology.ts"

const entity = (name: string, properties: unknown[], links: unknown[] = []) => ({ irVersion: "0.1", artifactId: name + ".entity", kind: "entity", namespace: name.split(".")[0],
  name, version: "0.1.0", lifecycle: "draft", scope: {}, dependencies: [], provenance: { source: "authoring_sdk" }, payload: { entityVersion: "2.0", objectType: { name, properties, links } } })
const property = (id: string, kind: string, extra = {}) => ({ id, type: { kind, ...extra } })
const at = property("ordered_at", "timestamp", { timezone: "utc" })
const orders = [
  entity("shop.Customer", [property("region", "text"), at]),
  entity("shop.Order", [property("status", "text"), property("units", "integer"), property("currency", "text"),
    property("price", "decimal", { scale: 2, currencySource: { property: "currency" } }), at],
    [{ id: "customer", target: "shop.Customer", cardinality: { from: "many", to: "one", required: true } }]),
]
const artifacts = JSON.stringify(orders)
const panel = (item = ""): StudioPanel => ({ app: "", section: "answers", item, stamp: "", release: "", state: "", stale: false, saved: false, apps: [], tools: [], title: "", caption: "",
  group: "", rows: [], heading: "", description: "", matrices: [], graphs: [], layouts: [], terms: [], vocabulary: [], fields: [], controls: [], notes: [], review: "", testing: "" })
const ctx = { dir: "", project: projectOf([makeDesign("records", "Requests", "Operations", "requests")]), people: [], editor: { id: "a", publish: true, assign: true } }

test("the question form offers each record's own fields and the fields of records it links to", () => {
  const types = answerTypes(orders)
  expect(types.map(type => [type.id, type.label])).toEqual([["shop.Customer", "Customer"], ["shop.Order", "Order"]])
  expect(types[1]!.linked.map(fact => [fact.id, fact.label])).toEqual([["customer.region", "Customer · Region"], ["customer.ordered_at", "Customer · Ordered at"]])
  expect(answerTypes([entity("co_leave.Record", [])], { co_leave: "Leave" })[0]!.label).toBe("Leave")
  const view = form(panel("shop.Order"))
  answers(view, ctx, () => ({ artifacts }), async () => ({ answerable: true, blockers: [] }))
  expect(view.panel.fields.find(field => field.key === "measure")!.options.map(option => option.label)).toEqual(["Count records", "Total of Units", "Total of Price"])
  expect(view.panel.fields.find(field => field.key === "split")!.options).toHaveLength(7)
  expect(() => metricFor({ id: "a.B", label: "Box", own: [], linked: [] }, "")).toThrow("no date or time field")
})

test("the check changes nothing and gives every reason once", async () => {
  const asked: unknown[] = []
  const report: AnswerReport = { answerable: false, blockers: [
    { kind: "policy_marked_field", objectType: "shop.Order", property: "status" }, { kind: "policy_marked_field", objectType: "shop.Order", property: "status" },
    { kind: "unit_conflict", objectType: "shop.Order", requiredPartitionPaths: ["customer.region"] }] }
  const view = form(panel("shop.Order"))
  answers(view, ctx, () => ({ artifacts }), async (_, metrics, request) => { asked.push(JSON.parse(metrics)[0].type_params.expr, request); return report })
  const values = view.panel.fields.map(field => ({ measure: "units", split: "status,customer.region"})[field.key] ?? field.value)
  const result = await view.submit({ command: "check", digest: "", values })
  expect(asked).toEqual(["units", { objectTypes: ["shop.Order"], metrics: ["studio.answer"], dimensions: ["status", "customer.region"], filterDimensions: [], requireClosedWorld: false }])
  expect(result).toMatchObject({ readOnly: true, outcome: "blocked", lines: [
    "Status in Order is protected. Only people allowed to see it can get this answer.",
    "The amounts can be in different units or currencies. Split the answer by Customer · Region."] })
  expect(explainBlocker(answerTypes(orders)[1]!, { kind: "something_new" })).toContain("something new")
})

test("the engine answers a real question and refuses an incomplete one", async () => {
  const type = answerTypes(orders)[1]!
  const ask = (dimensions: string[], field = "units") => askEngine(artifacts, metricFor(type, field), { objectTypes: [type.id], metrics: ["studio.answer"], dimensions, filterDimensions: [], requireClosedWorld: false })
  expect(await ask(["status", "customer.region"])).toEqual({ answerable: true, blockers: [] })
  expect((await ask(["colour"])).blockers.map(blocker => explainBlocker(type, blocker))).toEqual(["Colour isn’t a field of Order or of a record it links to."])
  expect((await ask([], "price")).blockers.map(blocker => explainBlocker(type, blocker))).toEqual(["The amounts can be in different units or currencies. Split the answer by Currency."])
  expect((await ask(["currency"], "price")).answerable).toBe(true)
}, 30_000)

test("whole-number amounts are never added across currencies", async () => {
  const minor = JSON.stringify([entity("shop.Order", [property("amount_minor", "integer"), property("currency", "enum"), property("units", "integer"), at])])
  const check = async (measure: string, split = "") => {
    const view = form(panel("shop.Order"))
    answers(view, ctx, () => ({ artifacts: minor }), async () => ({ answerable: true, blockers: [] }))
    expect(view.panel.fields.find(field => field.key === "measure")!.options.map(option => option.label)).toEqual(["Count records", "Total of Amount", "Total of Units"])
    return view.submit({ command: "check", digest: "", values: view.panel.fields.map(field => ({ measure, split })[field.key] ?? field.value) })
  }
  expect(await check("amount_minor")).toMatchObject({ outcome: "blocked", lines: ["The amounts can be in different currencies. Split the answer by Currency."] })
  expect(await check("amount_minor", "currency")).toMatchObject({ outcome: "allowed" })
  expect(await check("units")).toMatchObject({ outcome: "allowed" })
})
