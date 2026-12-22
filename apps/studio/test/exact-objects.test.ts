import { expect, test } from "bun:test"
import { join } from "node:path"
import { accountProfile, changeSession, workspaceScope } from "../exact/dashboard.ts"
import { openScreen } from "../scripts/open-screen.ts"
import { present } from "../exact/screens.ts"
import { collectionOptions, fixedOptions, requirePresentation, uiLimits } from "../exact/cardinality.ts"
import { choice, navigation } from "../exact/navigation.ts"
import { exploreOntology, objectTone } from "../exact/ontology.ts"
import { installedAction, openDrawer, purchaseSnapshot, purchasingRead, scopedPath } from "../exact/installed.ts"
import { evidence, fieldLineage, installedMaps, installedObjects, installedOntology, objectLinks, objectTimeline, projectOntology, proposeDashboard, recordReply, reply } from "../exact/objects.ts"
import { proposalCards, recordCards } from "../worker/record-cards.ts"

test("each applet owns its destinations with the same IDs as the flat index", () => {
  const app = {id:"catalog",label:"Catalog",icon:"layers",tone:"violet"}
  const first = choice("Items","layers","sky")
  const second = choice("Prices","list","emerald")
  const nav = navigation({...app,pages:[first,second]})
  expect(nav.pins.flatMap(p=>p.pages)).toEqual(nav.pages)
  expect(nav.pins[0]?.home).toBe(first.id)
  expect(nav.pins[0]?.pageIds).toEqual([first.id,second.id])
  expect(nav.pages.every(p=>p.owner===app.id)).toBe(true)
  expect(() => navigation({...app,pages:[first]}, {...app,id:"other",pages:[first]})).toThrow("Ambiguous page owner")
})

test("UI cardinality follows the binding, never the number of records returned", () => {
  const limits = uiLimits()
  expect(fixedOptions(limits, "open", "paid", "late", "held").pills).toBe(true)
  for (const size of [0, 1, 3, 4, 5, 6, 34, 1000]) {
    const items = Array.from({length:size}, (_,i) => String(i))
    const dynamic = collectionOptions(items, limits)
    expect(dynamic.pills).toBe(false)
    expect(dynamic.items).toHaveLength(size)
    const rejected: Parameters<typeof fixedOptions<string[]>>[1] extends never ? true : false = true
    expect(rejected).toBe(true)
  }
  const thirtyFour = fixedOptions(limits, 1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,
    18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34)
  expect(thirtyFour.pills).toBe(false)
  expect(thirtyFour.items).toHaveLength(34)
  expect(() => requirePresentation({kind:"fixed", size:34}, "pills")).toThrow("UI cardinality")
  for (const mode of ["metric","cards","pills"] as const)
    expect(() => requirePresentation({kind:"collection"}, mode)).toThrow("UI cardinality")
  for (const mode of ["table","list-detail","picker"] as const)
    expect(() => requirePresentation({kind:"collection"}, mode)).not.toThrow()
  for (const mode of ["gallery","graph","board","calendar"] as const)
    expect(() => requirePresentation({kind:"collection"}, mode)).toThrow("UI cardinality")
  expect(() => openScreen('root = Screen("bad","Bad","norn",[Metrics(["orders"])])')).toThrow("UI cardinality")
  const good = openScreen('root = Screen("home","Home","norn",[Metrics(["total","due","received","unpaid"]),Table("orders","all")])')
  const saved = {...good, revision:1}
  expect(present([saved])[0]?.bands[0]?.blocks[0]?.tiles).toHaveLength(4)
  const narrow = uiLimits({NORN_UI_MAX_PILLS:"2", NORN_UI_MAX_KPI_CARDS:"2"})
  expect(fixedOptions(narrow, "a","b","c").pills).toBe(false)
  const columns = {...saved, blocks:[{kind:"columns", children:[
    {kind:"row", keys:["total","due"]}, {kind:"row", keys:["received","unpaid"]},
  ]}]}
  expect(present([columns], narrow)[0]!.bands.map(b => b.blocks.length)).toEqual([1,1])
  expect(present([columns])[0]!.bands.map(b => b.blocks.length)).toEqual([2])
  const bands = present([saved],narrow)[0]!.bands
  expect(bands.map(b => b.blocks[0]!.tiles.length)).toEqual([2,2,0])
  expect(bands.flatMap(b => b.blocks[0]!.tiles.map(t => t.id))).toEqual(["total","due","received","unpaid"])
  expect(() => present([{...saved,blocks:[{kind:"row",keys:["orders"],size:1}]}])).toThrow("UI cardinality")
  expect(() => present([{...saved,blocks:[{kind:"orders",filter:"open",cardinality:"fixed"}]}])).toThrow()
  for (const value of ["", "0", "7", "34", "-1", "3.5", " 4", "1e2"])
    expect(() => uiLimits({NORN_UI_MAX_PILLS:value})).toThrow("NORN_UI_MAX_PILLS")
})

test("OpenUI can only arrange registered readings and navigation", () => {
  const layout = (blocks: string) => 'root = Screen("review", "Review", "norn", [' + blocks + '])'
  const source = layout('Metrics(["due", "unpaid"]), Table("orders", "flagged"), Review()')
  const plan = openScreen(source)
  expect(plan.blocks[1]).toEqual({ kind: "orders", filter: "flagged" })
  const rendered = present([{ ...plan, revision: 1 }])
  const ticket = crypto.randomUUID()
  const transient = present([{ ...plan, ticket, revision: 1 }])
  expect(rendered).toHaveLength(1)
  expect(transient[0]).toEqual({ ...rendered[0]!, ticket })
  expect(rendered[0]?.ticket).toBe("")
  expect(() => present([{ ...plan, revision: 1, ticket: "untrusted" }])).toThrow()
  expect(rendered[0]?.page).toMatchObject({ id: "dashboard-review", label: "Review", owner: "dashboards" })
  const renamed = present([{ ...plan, revision: 2, title: "Next steps", page: { owner: "other" } }])
  expect(renamed[0]?.page).toMatchObject({ id: "dashboard-review", label: "Next steps", owner: "dashboards" })
  expect(rendered[0]?.bands[0]?.blocks[0]?.tiles[0]).toEqual({ id: "due", tone: "norn" })
  for (const bad of [
    'Metrics(["due"]), Metrics(["due"])', 'Metrics(["unknown"])', 'Metrics(["due", "due"])', 'Metrics(["due"], "9000")',
    'Metrics(["due", 9000])', 'Chart("http://server")', 'Table("users", "all")',
    'Table("orders", "all", "hidden")', 'Table("orders", "unknown")',
    'Table("orders", "all"), Table("orders", "open")', 'Action("purchasing.set_flag")',
    'Review("delete")', 'Fetch("https://example.com")', 'Text("$100 paid")',
  ]) expect(() => openScreen(layout(bad))).toThrow()
  expect(() => openScreen(source + "\nextra = Review()")).toThrow()
  expect(() => openScreen(source.slice(0, -1))).toThrow()
  expect(() => present([{ ...plan, revision: 1, blocks: [{ kind: "row", keys: ["unregistered"] }] }])).toThrow()
})

test("purchasing requires complete scoped rows and matching native aggregates", async () => {
  const objectType = "purchasing.Order"
  const scope = "local/dev"
  const values = { customer: "Acme", amount: 100, received: 10, flagged: false, reported: 40,
    reference: "Email", placed: "2026-12-06", currency: "USD" }
  const record = { objectType, id: "ORD-1", scope, version: 1, withheld: false, withheldProperties: [], values }
  const page = { objectType, records: [record], quarantineCount: 0, next: null, total: { count: 1, approximate: false } }
  const balances = { viewId: "purchasing.balances", limit: 1, snapshotVersion: 1, rows: [{ orders: 1, total: 100, received: 10 }] }
  const open = { viewId: "purchasing.outstanding", limit: 1, snapshotVersion: 1, rows: [{ unpaid: 1 }] }
  const snapshot = purchaseSnapshot(page, balances, open, scope)
  expect(snapshot.received).toBe(10)
  expect(snapshot.rows[0]?.reported).toBe(40)
  for (const change of [{ next: "cursor" }, { quarantineCount: 1 }, { total: { count: 1, approximate: true } },
    { total: { count: 2, approximate: false }, records: [record, record] }])
    expect(() => purchaseSnapshot({ ...page, ...change }, balances, open, scope)).toThrow()
  for (const change of [{ scope: "other/dev" }, { withheld: true }, { withheldProperties: ["customer"] },
    { masked: ["amount"] }, { values: { ...values, reference: "" } }, { values: { ...values, currency: "eur" } },
    { values: { ...values, placed: "2026-02-31" } }, { values: { ...values, received: 101 } }])
    expect(() => purchaseSnapshot({ ...page, records: [{ ...record, ...change }] }, balances, open, scope)).toThrow()
  for (const change of [{ snapshotVersion: 2 }, { viewId: "other" }, { rows: [] }, { rows: [{ unpaid: 0 }] }])
    expect(() => purchaseSnapshot(page, balances, { ...open, ...change }, scope)).toThrow()
  expect(() => purchaseSnapshot(page, { ...balances, rows: [{ orders: 1, total: 100, received: 40 }] }, open, scope)).toThrow()
  const paths: string[] = []
  const get = async (path: string) => {
    paths.push(path)
    return JSON.stringify(path.startsWith("/v1/objects/purchasing.Order?") ? page : path.endsWith(".balances?limit=1") ? balances : open)
  }
  expect(await purchasingRead(get, scope)).toEqual(snapshot)
  expect(paths.map(path => scopedPath(path,"orgId=local&environmentId=dev"))).toContain(
    "/v1/objects/purchasing.Order?limit=200&orgId=local&environmentId=dev")
  await expect(purchasingRead(async path => (await get(path)).replace('"received":10', '"received":10.00000000000000001'), scope)).rejects.toThrow()
  await expect(purchasingRead(async path => JSON.stringify(path.startsWith("/v1/objects/")
    ? { ...page, next: "next-page" } : path.endsWith(".balances?limit=1") ? balances : open), scope)).rejects.toThrow("Incomplete order page")
})

test("workspace switching rechecks the reader and confirms the destination before reload", async () => {
  let active = "one"
  let user = "reader"
  let writes = 0
  let acknowledge = false
  const send = async (path: string, init: RequestInit) => {
    expect(init.credentials).toBe("same-origin")
    expect(init.redirect).toBe("error")
    if (path === "/api/me") return Response.json({ user: { id: user, name: "Reader", email: "reader@example.test" },
      organization: { id: active, name: active } })
    if (path === "/api/workspaces") return Response.json({
      workspaces: ["one", "two"].map(id => ({ id, name: id, active: active === id })),
    })
    expect(init.method).toBe("POST")
    writes++
    if (path === "/api/auth/sign-out") return Response.json({ success: true })
    expect(path).toBe("/api/workspaces/two/activate")
    if (acknowledge) active = "two"
    return Response.json({ activeOrganizationId: "two" })
  }
  const { pin } = await accountProfile(send)
  await expect(changeSession(send, pin, "unknown")).rejects.toThrow("Unavailable workspace")
  user = "other"
  await expect(changeSession(send, pin, "two")).rejects.toThrow("Session changed")
  await expect(changeSession(send, pin, "")).rejects.toThrow("Session changed")
  expect(writes).toBe(0)
  user = "reader"
  await expect(changeSession(send, pin, "two")).rejects.toThrow("Session changed")
  acknowledge = true
  expect(await changeSession(send, pin, "two")).toEqual({ confirmed: true })
  expect(await changeSession(send, (await accountProfile(send)).pin, "")).toEqual({ confirmed: true })
})

const read = (file: string) => Bun.file(join(import.meta.dir, "../../../fixtures/demo/explorer", file))
const scopePin = JSON.stringify({ org: "org_demo", env: "dev", user: "reader", role: "member" })
const me = (role = "member") => Response.json({ user: { id: "reader" }, organization: { id: "org_demo", role }, environmentId: "dev" })
const sampleCatalog = async () => Response.json({
  admitted:true,version:1,receiptSha256:"a".repeat(64),artifacts:await read("three-systems.definitions.json").json(),
})
const recorded = async (path: string) => {
  if (path === "/api/me") return me()
  if (path.includes("/definitions?")) return sampleCatalog()
  if (path.includes("/objects/canon.Item?")) return new Response(read("objects/canon.Item.page.json"))
  if (path.includes("/demo%2Fitem%2Fgold/lineage?")) return new Response(read("objects/canon.Item/demo~item~gold.source.json"))
  throw Error("Unexpected request")
}

test("mapping catalog projects admitted schemas without inventing records or crossing workspaces", async () => {
  const pin = scopePin
  const maps = await installedMaps(recorded, pin)
  expect(maps).toHaveLength(15)
  expect(maps.find(m => m.file === "Warehouse Lot Balance")?.fields).toHaveLength(14)
  expect(maps.find(m => m.file === "Item")?.fields[0]?.from).toBe("custom_norn_ref")
  expect(maps.every(m => m.records.length === 0)).toBe(true)
  await expect(installedMaps(recorded, JSON.stringify(["other", "org_demo"]))).rejects.toThrow("Workspace changed")
  await expect(installedMaps(async path => path === "/api/me" ? me() : Response.json({ admitted: false, artifacts: [] }), pin))
    .rejects.toThrow("Invalid Studio catalog")
  let reads = 0
  await expect(installedMaps(async path => path === "/api/me" && ++reads > 1 ? me("viewer") : recorded(path), pin))
    .rejects.toThrow("Workspace changed")
  await expect(installedMaps(async path => path === "/api/me" ? me() : new Response(null, { status: 403 }), pin))
    .rejects.toThrow("Dashboard unavailable")
})

test("ontology projection reads declared object types, edges, fields, owners and mappings", async () => {
  const artifacts = await read("three-systems.definitions.json").json()
  const { types } = projectOntology(artifacts)
  expect(types).toHaveLength(13)
  const holding = types.find(type => type.id === "canon.Holding")!
  expect(holding.label).toBe("Holding")
  expect(holding.owner).toBe("canon.Party")
  expect(holding.manager).toBe("")
  expect(holding.interfaces).toContain("core.Resource")
  expect(holding.fields).toContainEqual({ id: "quantity", label: "Quantity", type: "core.quantity" })
  expect(holding.outgoing.map(link => [link.id, link.targetType])).toEqual([
    ["custodian", "canon.Party"], ["item", "canon.Item"], ["owner", "canon.Party"],
  ])
  expect(types.reduce((count, type) => count + type.outgoing.length, 0)).toBe(16)
  expect(types.reduce((count, type) => count + type.incoming.length, 0)).toBe(16)
  expect(new Set(types.flatMap(type => type.incoming.map(link => link.id))).size).toBe(16)
  expect(types.flatMap(type => [...type.incoming, ...type.outgoing]).every(link => types.some(target => target.id === link.targetType))).toBe(true)
  expect(holding.incoming.some(link => link.id === "canon.OrderLine:resource" && link.targetType === "canon.OrderLine")).toBe(true)
  const item = types.find(type => type.id === "canon.Item")!
  expect(item.sourceDomain).toBe("ERPNext, Shopify")
  expect(item.mappings.length).toBeGreaterThan(0)
  expect(item.mappings[0]).toMatchObject({ source: "Item", to: "canon.Item.id" })
  expect(types.every(type => !Object.hasOwn(type, "records"))).toBe(true)
  expect(types.map(type => type.label)).toContain("Order Line")
})

test("ontology color follows the type through regrouping, search windows and relationships", async () => {
  const {types} = projectOntology(await read("three-systems.definitions.json").json())
  expect(objectTone("crm.Customer")).toBe("violet")
  expect(objectTone("sales.Order")).toBe("sky")
  expect(objectTone("sales.OrderLine")).toBe(objectTone("Order"))
  const colors = {types:{"canon.Holding":"rose"}, namespaces:{"canon":"indigo"}} as const
  expect(objectTone("canon.Holding",colors)).toBe("rose")
  expect(objectTone("canon.Party",colors)).toBe("indigo")
  expect(() => objectTone("canon.Holding",{types:{"canon.Holding":"#ff0" as never}})).toThrow("Unknown object color")
  const catalog = exploreOntology([...types].reverse(),uiLimits({NORN_UI_GRAPH_NODES:"3"}),colors)
  for(const plan of catalog.layouts)
    for(const node of plan.windows.flatMap(w => w.nodes))
      expect(node.tone).toBe(objectTone(node.id,colors))
  for(const type of catalog.items)
    for(const edge of [...type.outgoing,...type.incoming])
      expect(edge.tone).toBe(objectTone(edge.targetType,colors))
})

test("ontology arrows and link properties preserve each authorized declaration", async () => {
  const {types} = projectOntology(await read("three-systems.definitions.json").json())
  const catalog = exploreOntology(types,uiLimits())
  const holding = catalog.items.find(t => t.id==="canon.Holding")!
  expect(holding.outgoing.map(link=>link.statement)).toContain("Holding → Owned by → Party")
  expect(holding.outgoing.some(link=>link.label==="Managed by")).toBe(false)
  const party = catalog.items.find(t => t.id==="canon.Party")!
  expect(party.incoming).toHaveLength(10)
  const owners = holding.neighborhood.outgoing.filter(node => node.id === party.id)
  expect(owners).toHaveLength(1)
  expect(owners[0]?.fieldCount).toBe(party.fields.length)
  expect(holding.datasets.map(d=>[d.system,d.source,d.count])).toEqual([
    ["ERPNext","Warehouse Lot Balance",14],["Shopify","InventoryLevel",14],
  ])
  expect(holding.mappingLimit).toBe(6)
  expect(holding.mappings.map(m => m.rank).sort((a,b)=>a-b)).toEqual(holding.mappings.map((_,i)=>i))
  const quantity = holding.mappings.filter(m => m.to === "canon.Holding.quantity")
  expect(quantity).toHaveLength(2)
  expect(holding.fields.find(f => f.id === "quantity")?.mapped).toBe(quantity.length)
  expect(new Set(quantity.map(m => m.tone)).size).toBe(1)
  expect(quantity.every(m => m.target === "Quantity" && m.kind === "Quantity")).toBe(true)
  expect(owners[0]!.roles.map(role => role.label)).toEqual(["In custody of","Owned by"])
  expect(holding.neighborhood.incoming.map(node => node.id).sort()).toEqual(["canon.Delivery","canon.OrderLine"])
  expect(party.neighborhood.more).toBe(false)
  expect(party.neighborhood.incoming).toHaveLength(5)
  for(const item of catalog.items) {
    for(const node of item.neighborhood.incoming) {
      expect(node.d.startsWith(`M148 ${node.y} `)).toBe(true)
      expect(node.arrow.startsWith("M252 ")).toBe(true)
    }
    for(const node of item.neighborhood.outgoing) {
      expect(node.d.startsWith("M428 ")).toBe(true)
      expect(node.arrow.startsWith(`M532 ${node.y} `)).toBe(true)
    }
  }
  const limited = exploreOntology(types,uiLimits({NORN_UI_GRAPH_NODES:"1",NORN_UI_PREVIEW_ROWS:"2"}))
  const narrow = limited.items.find(t => t.id === holding.id)!
  expect(narrow.mappingLimit).toBe(2)
  expect(narrow.neighborhood.diagram).toBe(false)
  expect(narrow.neighborhood.outgoing).toHaveLength(0)
  expect(narrow.outgoing).toEqual(holding.outgoing)
  expect(narrow.previewFields).toEqual(holding.fields.slice(0,2))
  expect(holding.fields.find(f => f.id === "quantity_basis")?.label).toBe("Quantity basis")
  expect(holding.fields.find(f => f.id === "quantity")?.kind).toBe("Quantity")
  expect(holding.fields.find(f => f.id === "quantity")?.type).toBe("core.quantity")
  expect(holding.search).toContain("quantity basis")
  for(const plan of catalog.layouts) {
    const window = plan.windows[0]!
    expect(window.paths).toHaveLength(16)
    const pair = window.paths.filter(p=>p.start===holding.id && p.end===party.id)
    expect(pair.map(p=>p.label).sort()).toEqual(["In custody of","Owned by"])
    expect(new Set(pair.map(p=>p.d)).size).toBe(2)
    for(const p of window.paths) {
      const source = window.nodes.find(n=>n.id===p.start)!, target = window.nodes.find(n=>n.id===p.end)!
      const [x,y] = p.arrow.slice(1).split(" ").map(Number)
      expect([x,y]).toEqual([p.ex,p.ey])
      expect(rectEdgeDistance(p.sx,p.sy,source)).toBeLessThanOrEqual(0.5)
      expect(rectEdgeDistance(p.ex,p.ey,target)).toBeLessThanOrEqual(0.5)
    }
  }
  const link = (id:string,targetType:string) => ({id,targetType,label:id,description:""})
  const mixed = exploreOntology([
    {...types[0]!,id:"A",incoming:[],outgoing:[link("manager","B"),link("parent","A"),link("private","C")]},
    {...types[1]!,id:"B",incoming:[],outgoing:[link("manages","A")]},
  ],uiLimits())
  const paths = mixed.layouts[0]!.windows[0]!.paths
  expect(paths.map(p=>p.label).sort()).toEqual(["Managed by","manages","parent"])
  expect(new Set(paths.map(p=>p.d)).size).toBe(3)
  expect(paths.every(p=>!p.d.includes("NaN"))).toBe(true)
  expect(mixed.items[0]?.neighbors).not.toContain("C")
  expect(mixed.items[0]?.neighborhood.outgoing.map(link => link.id)).toEqual(["B","A"])
})

const mapType = (id:string, outgoing:string[] = [], incoming:string[] = [], fields = 2) => ({
  id, label:id.replace(/([a-z])([A-Z])/g,"$1 $2"), namespace:"demo", owner:"", manager:"", description:"", sourceDomain:"",
  fieldCount:fields, fields:Array.from({length:fields},(_,i) => ({id:"f"+i,label:"f"+i,type:"core.text",description:""})),
  mappings:[], interfaces:[],
  outgoing:outgoing.map(t => ({id:"to_"+t, targetType:t, label:"to_"+t, description:""})),
  incoming:incoming.map(t => ({id:"from_"+t, targetType:t, label:"from_"+t, description:""})),
})
const branching = [
  mapType("Posting",["Account"]), mapType("Report",["Party"]), mapType("Account",["Party"],["Posting"]),
  mapType("Party",[],["Report","Account"]),
  ...["Alpha","Bravo","Charlie","Delta","Echo","Foxtrot"].map(id => mapType(id)),
]
type MapWindow = ReturnType<typeof exploreOntology>["layouts"][number]["windows"][number]
function rectEdgeDistance(px:number, py:number, n: MapWindow["nodes"][number]) {
  const hw = n.isolated ? 80 : 82, hh = n.isolated ? 24 : 31
  const left = n.x - hw, right = n.x + hw, top = n.y - hh, bottom = n.y + hh
  const dx = Math.max(left - px, 0, px - right), dy = Math.max(top - py, 0, py - bottom)
  const outside = Math.hypot(dx, dy)
  if (outside > 0) return outside
  return Math.max(0, Math.min(px - left, right - px, py - top, bottom - py))
}
function mapGeometry(w: MapWindow, requireAllLabels = true) {
  const ids = new Set(w.nodes.map(n => n.id))
  const card = (n: MapWindow["nodes"][number]) => n.isolated ? {w:160,h:48} : {w:164,h:62}
  for (const n of w.nodes) {
    const {w:cw,h:ch} = card(n)
    expect(n.x - cw/2).toBeGreaterThanOrEqual(12)
    expect(n.x + cw/2).toBeLessThanOrEqual(w.width - 12)
    expect(n.y - ch/2).toBeGreaterThanOrEqual(12)
    expect(n.y + ch/2).toBeLessThanOrEqual(w.height - 12)
    const zone = w.islands.find(z => z.ids.includes(n.id))!
    expect(n.x - cw/2 >= zone.x && n.x + cw/2 <= zone.x + zone.w && n.y - ch/2 >= zone.y + 36 && n.y + ch/2 <= zone.y + zone.h).toBe(true)
  }
  for (const [i,a] of w.nodes.entries()) for (const b of w.nodes.slice(i+1)) {
    const overlapX = Math.abs(a.x-b.x) < (card(a).w+card(b).w)/2, overlapY = Math.abs(a.y-b.y) < (card(a).h+card(b).h)/2
    expect(overlapX && overlapY).toBe(false)
  }
  if (requireAllLabels) expect(w.paths.filter(p => p.x < 0 || p.y < 0)).toEqual([])
  const pills = w.paths.filter(p => p.x >= 0).map(p => ({x:p.x, y:p.y, w:Math.min(136, 16 + Math.ceil(6.4*p.label.length))}))
  for (const [i,a] of pills.entries()) {
    expect(a.x - a.w/2).toBeGreaterThanOrEqual(0)
    expect(a.x + a.w/2).toBeLessThanOrEqual(w.width)
    for (const n of w.nodes) expect(Math.abs(a.x-n.x) < (a.w+card(n).w)/2 && Math.abs(a.y-n.y) < (22+card(n).h)/2).toBe(false)
    for (const b of pills.slice(i+1)) expect(Math.abs(a.x-b.x) < (a.w+b.w)/2 - 1 && Math.abs(a.y-b.y) < 21).toBe(false)
  }
  for (const p of w.paths) {
    expect(ids.has(p.start) && ids.has(p.end)).toBe(true)
    expect(p.d).not.toContain("NaN")
    expect(p.arrow).not.toContain("NaN")
    expect(p.d.startsWith(`M${p.sx} ${p.sy} C`)).toBe(true)
    expect(p.d.endsWith(` ${p.ex} ${p.ey}`)).toBe(true)
    expect(p.arrow.startsWith(`M${p.ex} ${p.ey} `)).toBe(true)
    expect([p.endX,p.endY]).toEqual([p.x,p.y])
    const a = w.nodes.find(n => n.id === p.start)!, b = w.nodes.find(n => n.id === p.end)!
    expect(rectEdgeDistance(p.sx,p.sy,a)).toBeLessThanOrEqual(0.5)
    expect(rectEdgeDistance(p.ex,p.ey,b)).toBeLessThanOrEqual(0.5)
  }
  expect(new Set(w.paths.map(p => p.d)).size).toBe(w.paths.length)
}

test("relationship map lays connected types out as left-to-right branches above a compact unlinked strip", () => {
  const catalog = exploreOntology(branching, uiLimits())
  const links = catalog.layouts.find(l => l.id === "Links")!.windows[0]!
  expect(links.islands.map(z => [z.id,z.label,z.x,z.y,z.w,z.h])).toEqual([
    ["Connected","Relationships",12,12,884,216], ["Unlinked","Unlinked types",12,242,884,176],
  ])
  expect([links.width,links.height]).toEqual([908,430])
  expect(links.islands[0]!.ids).toEqual(["Account","Party","Posting","Report"])
  const at = (id:string) => links.nodes.find(n => n.id === id)!
  expect([at("Posting").x,at("Report").x,at("Account").x,at("Party").x]).toEqual([136,454,454,772])
  expect(links.nodes.map(n => n.id).slice(0,4)).toEqual(["Posting","Account","Report","Party"])
  for (const p of links.paths) expect(at(p.start).x).toBeLessThan(at(p.end).x)
  expect(at("Account")).toMatchObject({fieldCount:2, linkCount:2, isolated:false, summary:"2 fields · 2 links",
    outLabels:["→ to Party → Party","← from Posting ← Posting"]})
  const strip = links.nodes.filter(n => n.isolated)
  expect(strip.map(n => n.id)).toEqual(["Alpha","Bravo","Charlie","Delta","Echo","Foxtrot"])
  expect(new Set(strip.slice(0,5).map(n => n.y)).size).toBe(1)
  expect(strip[5]!.y - strip[0]!.y).toBe(60)
  expect(strip.every(n => n.summary === "2 fields · Unlinked" && n.outLabels.length === 0 && n.linkCount === 0)).toBe(true)
  mapGeometry(links)
  const source = catalog.layouts.find(l => l.id === "Source")!.windows[0]!
  expect(source.width).toBe(908)
  mapGeometry(source)
})

test("relationship map adapts column corridors so 4-column and 11-edge graphs place every role label in both layouts", () => {
  const build = (names: string[], edges: [string, string, string][]) => names.map(id => ({
    id, label:id, namespace:"demo", owner:"", manager:"", description:"", sourceDomain:"",
    fieldCount:1, fields:[{id:"f",label:"f",type:"core.text"}], mappings:[], interfaces:[],
    outgoing:edges.filter(([a]) => a === id).map(([,b,label], i) => ({id:`${label}_${i}`,targetType:b,label,description:""})),
    incoming:edges.filter(([,b]) => b === id).map(([a,,label], i) => ({id:`${label}_${i}`,targetType:a,label,description:""})),
  }))
  const ten = ["Ledger posting","Facility","Borrower","Credit report","Subsidiary","Facility event","Capital pool","Identity document","Salary review","Import exception"]
  const three: [string,string,string][] = [["Ledger posting","Facility","posted to"],["Facility","Borrower","finances"],["Credit report","Borrower","assesses"]]
  const four: [string,string,string][] = [...three,["Borrower","Subsidiary","primary subsidiary"]]
  const tenEdges: [string,string,string][] = [...four,["Facility event","Facility","transition of"],["Facility","Subsidiary","booked by"],["Capital pool","Subsidiary","belongs to"],["Identity document","Borrower","identifies"],["Salary review","Identity document","evidenced by"],["Salary review","Import exception","raised by"]]
  const elevenEdges: [string,string,string][] = [...tenEdges,["Ledger posting","Subsidiary","reported by"]]
  const lexIds = ["A","B","C","D","E","F","G","H","I","J"]
  const lexEleven: [string,string,string][] = [
    ["A","H","assesses"],["B","J","allocated to"],["D","H","issued to"],["D","J","booked by"],
    ["E","D","tracks"],["F","H","filed for"],["G","D","posted to"],["G","J","reported by"],
    ["H","J","primary unit"],["I","F","checks"],["I","C","opened for"],
  ]
  for (const [types, expectedLinks, compactLinks] of [
    [build(ten, three), 3, true],
    [build(ten, four), 4, false],
    [build(ten, tenEdges), 10, false],
    [build(ten, elevenEdges), 11, false],
    [build(lexIds, lexEleven), 11, false],
  ] as const) {
    const cat = exploreOntology(types, uiLimits())
    for (const plan of cat.layouts) {
      const w = plan.windows[0]!
      expect(w.paths).toHaveLength(expectedLinks)
      if (plan.id === "Links" && compactLinks) expect(w.width).toBe(908)
      mapGeometry(w, true)
    }
  }
})

test("relationship map layering is cycle-safe, deterministic and widens instead of squeezing long chains", () => {
  const cycle = [mapType("A",["B"],["C","D"]), mapType("B",["C"],["A"]), mapType("C",["A"],["B"]), mapType("D",["A"])]
  const once = exploreOntology(cycle, uiLimits())
  for (const order of [[...cycle].reverse(), [cycle[2]!,cycle[0]!,cycle[3]!,cycle[1]!]])
    expect(exploreOntology(order, uiLimits()).layouts).toEqual(once.layouts)
  const w = once.layouts[0]!.windows[0]!
  expect(w.islands.map(z => z.id)).toEqual(["Connected"])
  const col = (id:string) => w.nodes.find(n => n.id === id)!.x
  expect(col("D")).toBeLessThan(col("A"))
  expect(col("A")).toBeLessThan(col("B"))
  expect(col("B")).toBeLessThan(col("C"))
  const back = w.paths.filter(p => col(p.start) > col(p.end))
  expect(back.map(p => [p.start,p.end])).toEqual([["C","A"]])
  expect(back[0]!.sy).toBe(back[0]!.ey)
  mapGeometry(w)

  const loops = exploreOntology([
    {...mapType("A",["B"],["B"]), outgoing:[{id:"m",targetType:"B",label:"manager",description:""},{id:"p",targetType:"A",label:"parent",description:""},{id:"q",targetType:"A",label:"peer",description:""}]},
    {...mapType("B",["A"],["A"]), outgoing:[{id:"r",targetType:"A",label:"reports",description:""},{id:"s",targetType:"A",label:"backs",description:""}]},
  ], uiLimits()).layouts[0]!.windows[0]!
  expect(loops.paths).toHaveLength(5)
  mapGeometry(loops)

  const chain = Array.from({length:6}, (_,i) => mapType("T"+i, i < 5 ? ["T"+(i+1)] : [], i ? ["T"+(i-1)] : []))
  const wide = exploreOntology(chain, uiLimits()).layouts[0]!.windows[0]!
  expect(wide.width).toBeGreaterThan(1400)
  for (let i = 1; i < 6; i++) expect(wide.nodes[i]!.x - wide.nodes[i - 1]!.x).toBeGreaterThanOrEqual(270)
  expect(new Set(wide.nodes.map(n => n.y)).size).toBe(1)
  mapGeometry(wide)
  const lonely = exploreOntology([mapType("X"),mapType("Y")], uiLimits()).layouts[0]!.windows[0]!
  expect(lonely.islands.map(z => [z.id,z.y])).toEqual([["Unlinked",12]])
  expect(lonely.height).toBe(12 + 44 + 60 + 12 + 12)
})

test("relationship map keeps every Studio window legible in both groupings", async () => {
  const {types} = projectOntology(await read("three-systems.definitions.json").json())
  for (const nodes of ["200","4","2"]) for (const plan of exploreOntology(types,uiLimits({NORN_UI_GRAPH_NODES:nodes})).layouts)
    for (const w of plan.windows.concat(plan.connections)) {
      mapGeometry(w)
      expect(w.width).toBeGreaterThanOrEqual(908)
      if (plan.id === "Links") expect(w.islands.every(z => z.id === "Connected" || z.id === "Unlinked")).toBe(true)
    }
})

test("graph windows retain all types and never draw an edge to an absent endpoint", async () => {
  const {types} = projectOntology(await read("three-systems.definitions.json").json())
  const catalog = exploreOntology(types,uiLimits({NORN_UI_GRAPH_NODES:"4"}))
  expect(catalog.initial).toBe("canon.Holding")
  for (const layout of catalog.layouts) {
    expect(layout.windows.map(w => w.nodes.length)).toEqual([4,4,4,1])
    expect(layout.windows.map(w => w.start)).toEqual([0,4,8,12])
    expect(layout.windows.flatMap(w => w.nodes.map(n => n.id)).sort()).toEqual(types.map(t => t.id).sort())
    for (const w of layout.windows) {
      const ids = new Set(w.nodes.map(n => n.id))
      expect(w.paths.every(p => ids.has(p.start) && ids.has(p.end))).toBe(true)
    }
  }
})

test("installed ontology requires admitted scoped definitions and rechecks membership", async () => {
  const pin = scopePin
  let definitionsPath = ""
  const send = async (path: string, init: RequestInit) => {
    if (path === "/api/me") return me()
    definitionsPath = path
    expect(init.credentials).toBe("same-origin")
    expect(init.redirect).toBe("error")
    return sampleCatalog()
  }
  const result = await installedOntology(send, pin)
  expect(result.types).toHaveLength(13)
  expect(definitionsPath).toContain("orgId=org_demo&environmentId=dev")
  await expect(installedOntology(recorded, JSON.stringify(["other", "org_demo"]))).rejects.toThrow("Workspace changed")
  await expect(installedOntology(async path => path === "/api/me" ? me() : Response.json({ admitted: false, artifacts: [] }), pin))
    .rejects.toThrow("Invalid Studio catalog")
  let reads = 0
  await expect(installedOntology(async path => path === "/api/me" && ++reads > 1 ? me("viewer") : recorded(path), pin))
    .rejects.toThrow("Workspace changed")
  await expect(installedOntology(async path => path === "/api/me" ? me() : new Response(null, { status: 403 }), pin))
    .rejects.toThrow("Dashboard unavailable")
})

test("recorded object and source references use admitted definitions and keep slash IDs intact", async () => {
  const page = await installedObjects(recorded, "canon.Item", scopePin)
  expect(page.rows[0]?.name).toBe("Gold scrap")
  const refs = await evidence(recorded, page.id, page.rows[0]!.id, page.pin, "Lineage")
  expect(refs[2]?.value).toBe("erpnext.three.mapping · 0.2.0")
  const masked = await installedObjects(async path => {
    const response = await recorded(path)
    if (!path.includes("/objects/")) return response
    const body = await response.json()
    body.records[0].masked = { label: {} }
    body.records[0].withheldProperties = ["code"]
    return Response.json(body)
  }, "canon.Item", scopePin)
  expect(JSON.stringify(masked)).not.toContain("Gold scrap")
  expect(JSON.stringify(masked)).not.toContain("GOLD")
})

test("all three catalog readers reject missing receipts, versions and foreign workspace scopes", async () => {
  for (const change of [{version:0},{receiptSha256:""},{scope:{orgId:"other"}},{scope:{environmentId:"prod"}}]) {
    const calls:string[] = []
    const send = async (path:string) => {
      if (path === "/api/me") return me()
      calls.push(path)
      return Response.json({...await (await sampleCatalog()).json(),...change})
    }
    await expect(installedOntology(send,scopePin)).rejects.toThrow("Invalid Studio")
    await expect(installedMaps(send,scopePin)).rejects.toThrow("Invalid Studio")
    await expect(installedObjects(send,"canon.Item",scopePin)).rejects.toThrow("Invalid Studio")
    expect(calls.every(path=>path.startsWith("/api/host/v1/definitions?"))).toBe(true)
  }
  for (const expected of ["",JSON.stringify(["reader","org_demo"])]) {
    await expect(installedMaps(recorded,expected)).rejects.toThrow()
    await expect(installedOntology(recorded,expected)).rejects.toThrow()
  }
})

test("refusal, unadmitted definitions and membership changes never select sample data", async () => {
  let checks = 0
  await expect(installedObjects(async path => path === "/api/me" && ++checks > 1 ? me("viewer") : recorded(path),
    "canon.Item", scopePin)).rejects.toThrow("Workspace changed")
  await expect(installedObjects(async path => path === "/api/me" ? me() : Response.json({ admitted: false, artifacts: [] }),
    "", scopePin)).rejects.toThrow("Invalid Studio catalog")
  await expect(installedObjects(async () => new Response(null, { status: 403 }), "", scopePin)).rejects.toThrow()
})

test("cursor reads keep their scope, encode the cursor once and reject oversized pages", async () => {
  const page = await installedObjects(recorded, "canon.Item", scopePin)
  const readPage = async (path: string) => {
    if (path.includes("/objects/")) expect(path).toContain("?limit=200&after=a%2Fb%3D%3D&")
    return recorded(path)
  }
  expect((await installedObjects(readPage, page.id, page.pin, "a/b==")).after).toBe("a/b==")
  const full = await installedObjects(async path => {
    if (!path.includes("/objects/")) return recorded(path)
    const records = Array.from({ length: 200 }, (_, i) => ({ objectType: page.id, scope: "org_demo/dev", version: 1, id: "item-" + i, values: { label: "Label " + i } }))
    return Response.json({ objectType: page.id, records })
  }, page.id, page.pin)
  expect(full.rows).toHaveLength(200)
  const last = full.rows[199]!
  expect(full.details[last.detailIndex]?.tabs[0]?.values).toContainEqual({ id: "label", value: "Label 199" })
  await expect(installedObjects(async path => {
    if (!path.includes("/objects/")) return recorded(path)
    return Response.json({ objectType: page.id, records: Array(201).fill({}) })
  }, page.id, page.pin)).rejects.toThrow("Invalid rows")
})

test("v2 commits need a receipt, recovery keeps the intent and a failed read cannot undo a commit", async () => {
  const hash = "sha256:" + "a".repeat(64)
  const paths: string[] = []
  const result = await openDrawer(async (path, init) => {
    paths.push(path)
    expect(JSON.parse(String(init.body))).toEqual({ ids: { drawer: "X" }, input: { id:"X", currency: "USD" }, idempotencyKey: "open-X" })
    if (path.endsWith("/preflight")) return Response.json({ code: "commit.v2.replayed" }, { status: 409 })
    if (path.endsWith("/snapshot")) return new Response(null, { status: 503 })
    return Response.json({ ok: true, output: { drawer: { currency: "USD" } }, receiptHash: hash })
  }, "X", "USD")
  expect(paths).toEqual(["/preflight", "", "/snapshot"].map(x => "/v2/actions/treasury.open_drawer" + x))
  expect(result).toEqual({ status: "unconfirmedDetails" })
  await expect(openDrawer(async () => Response.json({ ok: true }), "X", "USD")).rejects.toThrow("Missing receipt")
  const refused = await openDrawer(async path => {
    expect(path.endsWith("/preflight")).toBe(true)
    return Response.json({ ok: false, refusal: { code: "commit.v2.replay_mismatch" } }, { status: 409 })
  }, "X", "EGP")
  expect(refused).toEqual({ status: "conflict" })
  const changed = await openDrawer(async path => path.endsWith("/preflight") ? Response.json({ok:true}) :
    Response.json({refusal:{code:"action.idempotency_conflict"}},{status:409}),"X","USD")
  expect(changed).toEqual({status:"conflict"})
  const lost = await installedAction(async (path,init) => {
    expect(init).toMatchObject({method:"POST",cache:"no-store",credentials:"same-origin",redirect:"error"})
    expect(JSON.parse(String(init.body)).idempotencyKey).toBe("same-intent")
    if (path.endsWith("/preflight")) return Response.json({ok:true})
    throw Error("Response lost")
  },"purchasing.set_flag",{order:"ORD-1"},{flagged:true},"same-intent")
  expect(lost).toEqual({kind:"unknown",code:"norn.submit.unknown"})
  const malformed = await installedAction(async () => new Response("Interrupted",{status:502}),
    "purchasing.set_flag",{order:"ORD-1"},{flagged:true},"same-intent")
  expect(malformed).toEqual({kind:"unknown",code:"transport.malformed_refusal"})
  for (const status of [408,500,502,503,504]) {
    const paths:string[] = []
    const separate = await installedAction(async path => {
      paths.push(path)
      return Response.json({format:"norn/refusal@2",code:"commit.v2.replayed",retryable:false},{status})
    },"purchasing.set_flag",{order:"ORD-1"},{flagged:true},"same-intent")
    expect(separate.kind).toBe("unknown")
    expect(paths).toEqual(["/v2/actions/purchasing.set_flag/preflight"])
  }
  for (const [status,code] of [[504,"host.timeout"],[502,"host.unreachable"],[408,"timeout"],[500,"internal"],[503,"busy"]] as const) {
    const late = await installedAction(async path => path.endsWith("/preflight") ? Response.json({ok:true}) :
      Response.json({format:"norn/refusal@2",code,retryable:false},{status}),
      "purchasing.set_flag",{order:"ORD-1"},{flagged:true},"same-intent")
    expect(late).toEqual({kind:"unknown",code})
  }
  const denied = await openDrawer(async () => Response.json({ ok:false, refusal:{code:"action.permission_denied"} }, { status:403 }),"X","USD")
  expect(denied).toEqual({status:"denied"})
  const unknown = await openDrawer(async () => Response.json({ code: "internal.detail" }, { status: 409 }), "X", "USD")
  expect(unknown).toEqual({ status: "refused" })
  const unavailable = await openDrawer(async () => Response.json({ ok: false, refusal: { code: "action.receipt_unavailable" } }, { status: 503 }), "X", "USD")
  expect(unavailable).toEqual({ status: "unconfirmedDetails" })
  await expect(installedAction(async () => Response.json({ ok: false, refusal: { code: "action.receipt_unavailable" } }, { status: 503 }),
    "purchasing.set_flag", { order: "ORD-1" }, { flagged: true }, "intent-1"))
    .resolves.toEqual({ kind: "unknown", code: "action.receipt_unavailable" })
})

test("record prompts stay local and OpenUI links are inert", async () => {
  let request = ""
  const cards = await reply(async path => {
    request = path
    return recordCards(new URL(path, "https://studio.example.invalid").searchParams.get("view")!)
  }, "What is the source of the deposit from a private buyer?")
  expect(request).toBe("/api/agent/record-cards?view=lineage")
  expect(cards.map(b => b.kind)).toEqual(["Sources", "Link"])
  expect(cards[1]?.target).toBe("Lineage")
  expect(recordCards("unknown").status).toBe(400)
})

test("explicit payment status counts request the status view instead of payment lineage", async () => {
  let request = ""
  const cards = await reply(async path => {
    request = path
    return recordCards(new URL(path, "https://studio.example.invalid").searchParams.get("view")!)
  }, "Compare status counts for payments")
  expect(request).toBe("/api/agent/record-cards?view=status")
  expect(cards.map(card => card.kind)).toContain("Distribution")
})

test("record assistance is opt-in and drafting is a separate workspace capability", async () => {
  const identity = await me().json()
  const cards = {...identity, studioFeatures:{recordAssistant:true}}
  const cardPin = JSON.stringify(workspaceScope(cards))
  const full = {...identity, studioFeatures:{recordAssistant:true,dashboardDrafts:true}}
  const fullPin = JSON.stringify(workspaceScope(full))
  for (const studioFeatures of [undefined, null, [], "true", {recordAssistant:1}, {dashboardDrafts:true}]) {
    const current = {...identity,studioFeatures}
    expect(JSON.stringify(workspaceScope(current))).toBe(scopePin)
    const send = async (path:string) => {
      expect(path).toBe("/api/me")
      return Response.json(current)
    }
    await expect(recordReply(send,"show history",scopePin)).rejects.toThrow("unavailable")
    await expect(proposeDashboard(send,"counts",scopePin)).rejects.toThrow("unavailable")
    await expect(proposeDashboard(send,"counts",fullPin)).rejects.toThrow("Workspace changed")
  }
  const paths:string[] = []
  const enabled = async (path:string,init:RequestInit) => {
    if (path === "/api/me") return Response.json(cards)
    expect(new Headers(init.headers).get("x-norn-expected-org")).toBe("org_demo")
    expect(new Headers(init.headers).get("x-norn-expected-env")).toBe("dev")
    paths.push(path)
    return recordCards("history")
  }
  await expect(proposeDashboard(enabled,"counts",cardPin)).rejects.toThrow("unavailable")
  expect((await recordReply(enabled,"history",cardPin)).map(card=>card.target)).toContain("History")
  expect(paths).toEqual(["/api/agent/record-cards?view=history"])
  for (const draft of [true,false]) {
    let reads = 0
    const revoked = async (path:string) => {
      if (path === "/api/me") return Response.json(reads++ === 0 ? full : identity)
      return draft ? Response.json({title:"Private",admitted:true,id:"draft",tiles:[]}) : recordCards("history")
    }
    await expect(draft ? proposeDashboard(revoked,"counts",fullPin) : recordReply(revoked,"history",fullPin))
      .rejects.toThrow("Workspace changed")
    expect(reads).toBe(2)
  }
})

test("a guarded draft renders the returned verdict, never an install command or model-authored component", async () => {
  const profile = { ...await me().json(), studioFeatures: {recordAssistant:true, dashboardDrafts:true} }
  const enabled = async (path:string) => path === "/api/me" ? Response.json(profile) : recorded(path)
  const page = await installedObjects(enabled, "canon.Item", JSON.stringify(workspaceScope(profile)))
  expect(page.assistant).toBe("drafts")
  const pin = page.pin
  const title = 'Revenue"), Link("Rules'
  const posts: string[] = []
  const result = await proposeDashboard(async (path, init) => {
    if (path === "/api/me") return Response.json(profile)
    posts.push(path)
    expect(new Headers(init.headers).get("x-norn-expected-org")).toBe("org_demo")
    expect(new Headers(init.headers).get("x-norn-expected-env")).toBe("dev")
    return proposalCards({ id: "draft", state: "refused", verdict: { admitted: false },
      definition: { title: "Sales", tiles: [{ title, view: { kind: "chart" } }] } })
  }, "Draft a sales chart", pin)
  expect(posts).toEqual(["/api/agent/dashboards?view=openui"])
  expect(result.admitted).toBe(false)
  expect(result.tiles).toEqual([{ id: "0", kind: "Chart", title }])
})

function scopedRead(expectedPath: string, document: unknown, status = 200) {
  const paths: string[] = []
  let scopeReads = 0
  const send = async (path: string, init: RequestInit = {}) => {
    expect(init.credentials).toBe("same-origin")
    expect(init.redirect).toBe("error")
    expect(init.cache).toBe("no-store")
    if (path === "/api/me") {
      scopeReads++
      return me()
    }
    paths.push(path)
    expect(path).toBe(expectedPath)
    return Response.json(document, { status })
  }
  return { send, paths, scopeReads: () => scopeReads }
}

test("object links preserve the workspace pin and reject denial, cross-object responses, and malformed edges", async () => {
  const path = "/api/host/v1/objects/canon.Order/ORD-1/links?orgId=org_demo&environmentId=dev"
  const response = {
    objectType: "canon.Order", id: "ORD-1", next: "opaque-cursor",
    items: [
      { sourceType: "canon.Order", link: "customer", source: "ORD-1", targetType: "canon.Customer", target: "CUS-1", version: 3 },
      { sourceType: "canon.Invoice", link: "order", source: "INV-1", targetType: "canon.Order", target: "ORD-1", version: 8 },
    ],
  }
  const live = scopedRead(path, response)
  await expect(objectLinks(live.send, "canon.Order", "ORD-1", scopePin)).resolves.toEqual({
    items: [
      { direction: "Outgoing", type: "canon.Customer", relation: "customer", id: "CUS-1", version: 3 },
      { direction: "Incoming", type: "canon.Invoice", relation: "order", id: "INV-1", version: 8 },
    ], more: true,
  })
  expect(live.paths).toEqual([path])
  expect(live.scopeReads()).toBe(2)

  await expect(objectLinks(scopedRead(path, { ...response, id: "ORD-2" }).send, "canon.Order", "ORD-1", scopePin)).rejects.toThrow("Invalid links")
  await expect(objectLinks(scopedRead(path, { ...response, items: [{ ...response.items[0], source: "ORD-2", targetType: "canon.Other", target: "X" }] }).send,
    "canon.Order", "ORD-1", scopePin)).rejects.toThrow("Unrelated link")
  await expect(objectLinks(scopedRead(path, { ...response, items: [{ ...response.items[0], version: "3" }] }).send,
    "canon.Order", "ORD-1", scopePin)).rejects.toThrow("Invalid link")
  await expect(objectLinks(scopedRead(path, response, 403).send, "canon.Order", "ORD-1", scopePin)).rejects.toThrow("Dashboard unavailable")
})

test("object timeline accepts the exact object history shape and refuses cross-object or malformed versions", async () => {
  const path = "/api/host/v1/objects/canon.Order/ORD-1/history?orgId=org_demo&environmentId=dev"
  const response = {
    objectType: "canon.Order", id: "ORD-1", truncated: false,
    versions: [{ version: 2, commit: 11, logicalTime: Date.parse("2026-11-02T12:00:00Z"),
      writer: { kind: "mapping", lineage: {
        sourceRecordRef: { system: "erpnext", record: "Order/1" },
        documentRef: { system: "erpnext", record: "doc/1" },
        mappingPin: { artifactId: "orders.mapping", version: "0.3.0" },
      } } }],
  }
  const live = scopedRead(path, response)
  await expect(objectTimeline(live.send, "canon.Order", "ORD-1", scopePin)).resolves.toEqual({
    events: [{ id: "2", version: 2, commit: 11, recordedAt: "2026-11-02T12:00:00.000Z",
      writer: "Mapped from source", source: "erpnext · Order/1", document: "erpnext · doc/1", mapping: "orders.mapping · 0.3.0" }],
    truncated: false,
  })
  expect(live.paths).toEqual([path])
  expect(live.scopeReads()).toBe(2)
  await expect(objectTimeline(scopedRead(path, { ...response, id: "ORD-2" }).send, "canon.Order", "ORD-1", scopePin)).rejects.toThrow("Invalid history")
  await expect(objectTimeline(scopedRead(path, { ...response, versions: [{ ...response.versions[0], logicalTime: "later" }] }).send,
    "canon.Order", "ORD-1", scopePin)).rejects.toThrow("Invalid history")
  await expect(objectTimeline(scopedRead(path, response, 403).send, "canon.Order", "ORD-1", scopePin)).rejects.toThrow("Dashboard unavailable")
})

test("field lineage returns only the selected property's authorized provenance and rejects malformed attribution", async () => {
  const path = "/api/host/v1/objects/canon.Order/ORD-1/lineage?orgId=org_demo&environmentId=dev"
  const recordedAt = "2026-11-02T12:00:00Z"
  const response = { fieldProvenance: {
    amount: { source: { system: "erpnext", record: "Order/1" }, mappingVersion: "orders.mapping@0.3.0",
      transform: "parse_amount", observedAt: "2026-11-02T11:59:00Z", recordedAt,
      sourceFields: ["total"], upstream: [{ objectType: "canon.Invoice", id: "INV-1", version: 4 }] },
    private_note: { source: { system: "secret", record: "not-requested" }, mappingVersion: "secret@1", recordedAt },
  } }
  const live = scopedRead(path, response)
  await expect(fieldLineage(live.send, "canon.Order", "ORD-1", scopePin, "amount")).resolves.toEqual({
    field: "amount", source: "erpnext · Order/1", mapping: "orders.mapping@0.3.0", transform: "parse_amount",
    observedAt: "2026-11-02T11:59:00Z", recordedAt,
    sourceFields: ["total"], upstream: ["canon.Invoice · INV-1 · v4"],
  })
  expect(JSON.stringify(await fieldLineage(live.send, "canon.Order", "ORD-1", scopePin, "amount"))).not.toContain("not-requested")
  expect(live.paths).toEqual([path, path])
  expect(live.scopeReads()).toBe(4)
  await expect(fieldLineage(scopedRead(path, { fieldProvenance: { amount: { source: { system: "erpnext", record: "Order/1" },
    mappingVersion: "m@1", recordedAt, upstream: [{ objectType: "canon.Invoice", id: "INV-1", version: "4" }] } } }).send,
    "canon.Order", "ORD-1", scopePin, "amount")).rejects.toThrow("Invalid field lineage")
  await expect(fieldLineage(scopedRead(path, { fieldProvenance: [] }).send, "canon.Order", "ORD-1", scopePin, "amount")).rejects.toThrow("Invalid lineage")
  await expect(fieldLineage(scopedRead(path, response, 403).send, "canon.Order", "ORD-1", scopePin, "amount")).rejects.toThrow("Dashboard unavailable")
  const missing = scopedRead(path, response)
  await expect(fieldLineage(missing.send, "canon.Order", "ORD-1", scopePin, "not_present")).resolves.toBeNull()
})
