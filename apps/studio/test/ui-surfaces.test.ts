import { expect, test } from "bun:test"
import { Program, assemble, authorClaims, modelClaims, parseRoutes, readScreens, resolveCall, type Files } from "../scripts/ui-surfaces.ts"

const table = `pub const ROUTE_TABLE: &[RouteMeta] = &[
    RouteMeta {
        method: "GET",
        template: "/v1/orders/{id}",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/orders/{id}/pay",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/cell/changes:plan",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/cell/changes:apply",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
];`
const routes = parseRoutes(table)
const app = `use Orders from "./orders.contract"
component App
  view
    column
      Orders(pin="")
`
const orders = `component Orders
  prop pin: string
  resource order = readOrder(pin, "a, b") as shape Order[] else empty()
  mutation paid as shape Paid
  action pay
    send paid = payOrder(pin)
  view
    column
      match first(order)
        case some(o)
          text o.name
      match paid
        case some(result)
          text result.message
        case none
          text "Not confirmed"
component Unused
  resource order = readOrder("", "") as shape Order[] else empty()
  view
    text order.name
`
const screens: Files = { "exact/app.contract": app, "exact/orders.contract": orders }
const client: Files = {
  "exact/app.ts": `import { load, pay } from "./orders.ts"
export function answer(name: string, args: string[]) {
  if (name === "readOrder") return load(args[0])
  if (name === "payOrder" && args[0]) return pay(args[0])
}`,
  "exact/orders.ts": `const host = "/api/host/v1/"
export const load = (id: string) => fetch(host + "orders/" + encodeURIComponent(id) + "?limit=1")
export async function pay(id: string) {
  const path = "/api/host/v1/orders/" + id + "/pay"
  return fetch(path, { method: "POST" })
}`,
}
const bindings = [{ id: "readOrder", name: "readOrder", arity: 2 }, { id: "payOrder", name: "payOrder", arity: 1 }]
const base = { screens, client, server: {}, bindings, routes, claims: [], relayed: () => true, root: "exact/app.contract#App" }
const admitted = (facts: ReturnType<typeof assemble>) => facts.bindings.map(item => [item.id, item.admits.map(admit => (admit.blocked ? "blocked " : "") + admit.mode + " " + admit.capability)])

test("bindings, reachable controls and outcomes are read from the source", () => {
  const facts = assemble(base)
  expect(admitted(facts)).toEqual([["readOrder", ["see route:GET /v1/orders/{id}"]], ["payOrder", ["do route:POST /v1/orders/{id}/pay"]]])
  expect(facts.links).toEqual({ "exact/app.contract#App": ["exact/orders.contract#Orders"] })
  expect(facts.controls.filter(item => item.page.endsWith("#Orders"))).toEqual([
    { page: "exact/orders.contract#Orders", binding: "readOrder", site: "exact/orders.contract:3", outcomes: ["shown"] },
    { page: "exact/orders.contract#Orders", binding: "payOrder", site: "exact/orders.contract:6", outcomes: ["shown", "committed", "refused"] },
  ])
})

test("a route the engine no longer declares keeps its own name", () => {
  const facts = assemble({ ...base, routes: routes.filter(route => !route.template.endsWith("/pay")) })
  expect(admitted(facts)[1]).toEqual(["payOrder", ["do route:POST /v1/orders/{}/pay"]])
})

test("a removed binding branch admits nothing and a removed screen call leaves no control", () => {
  const without = { ...client, "exact/app.ts": client["exact/app.ts"]!.replace(/  if \(name === "payOrder".*\n/, "") }
  expect(admitted(assemble({ ...base, client: without }))[1]).toEqual(["payOrder", []])
  const quiet = { ...screens, "exact/orders.contract": orders.replace("    send paid = payOrder(pin)\n", "    after(1, pay)\n") }
  expect(assemble({ ...base, screens: quiet }).controls.some(item => item.binding === "payOrder")).toBe(false)
})

test("a removed result leaves no outcome, and hiding only the failure leaves no refusal", () => {
  const control = (text: string) => assemble({ ...base, screens: { ...screens, "exact/orders.contract": text } }).controls.find(item => item.binding === "payOrder")!.outcomes
  const from = orders.indexOf("      match paid"), to = orders.indexOf("component Unused")
  expect(control(orders.slice(0, from) + orders.slice(to))).toEqual([])
  expect(control(orders.replace("        case none\n          text \"Not confirmed\"\n", ""))).toEqual(["shown", "committed"])
})

test("a removed link leaves the page unreachable", () => {
  expect(assemble({ ...base, screens: { ...screens, "exact/app.contract": app.replace("      Orders(pin=\"\")\n", "") } }).links).toEqual({})
})

test("a call the gateway refuses is marked blocked", () => {
  const facts = assemble({ ...base, relayed: (method: string) => method === "GET" })
  expect(admitted(facts)[1]).toEqual(["payOrder", ["blocked do route:POST /v1/orders/{id}/pay"]])
})

test("a partly built path names every route it can reach", () => {
  const found = resolveCall({ path: "/v1/cell/changes:\u0000", method: "POST" }, routes)
  expect(found.map(route => route.template)).toEqual(["/v1/cell/changes:plan", "/v1/cell/changes:apply"])
  expect(resolveCall({ path: "/v1/orders/\u0000/\u0000", method: "POST" }, routes).map(route => route.template)).toEqual(["/v1/orders/{}/{}"])
})

test("a screen that calls a binding with the wrong number of values is refused", () => {
  expect(() => readScreens({ "exact/a.contract": "component A\n  resource x = readOrder(1) as shape X\n" }, bindings)).toThrow("not admitted with 1 values")
})

test("an unknown action client method and a changed route table are refused", () => {
  const program = new Program({ "a.ts": "export const go = transport.client.erase(1)" })
  expect(() => program.reach([], ["a.ts#go"])).toThrow("client.erase")
  expect(() => parseRoutes(table.replace("effect: RouteEffect::Reads", "effect: reads()"))).toThrow("changed shape")
})

test("author claims need the editor to be reachable from the Studio service", () => {
  const lists = { "scripts/studio-actions.ts": "export const actionKinds = [\"action\"]", "scripts/domain-source.ts": "export function domainProgram() { return \"Norn.object(\" }" }
  const runtime = (body: string) => ({ ...lists, "scripts/studio-runtime.ts": `import { actionKinds } from "./studio-actions.ts"
import { domainProgram } from "./domain-source.ts"
export function studioRuntime() { ${body} }` })
  expect(authorClaims(runtime("return null"))).toEqual([])
  const found = authorClaims(runtime("return [actionKinds, domainProgram()]")).map(claim => claim.capability)
  expect(found).toContain("kind:action")
  expect(found).toContain("kind:object")
})

test("a view with a value Studio cannot draw is not claimed", () => {
  const view = (kind: string) => [{ payload: { extensions: { "norn.v2/1.0.0": { views: [{ viewId: "shop.totals", select: [{ name: "a", ty: { kind } }] }] } } } }]
  expect(modelClaims(view("decimal")).map(claim => claim.capability)).toEqual(["view:shop.totals"])
  expect(modelClaims(view("hologram"))).toEqual([])
})
