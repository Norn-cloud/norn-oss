import { expect, test } from "bun:test"
import { purchasingViews } from "./purchasing-definitions.ts"
import { workspaceScope } from "../exact/dashboard.ts"
import { installedWork, installedViews } from "../exact/installed-views.ts"
import { reviewLookup } from "../exact/lookup.ts"
import { viewPage } from "../exact/view-present.ts"

const me = { user: { id: "reader" }, organization: { id: "a b", role: "member" }, environmentId: "dev" }
const identity = JSON.stringify([me.user.id, me.organization.id])
const scopePin = (profile: unknown = me) => JSON.stringify(workspaceScope(profile))
const query = "?orgId=a%20b&environmentId=dev"
const defs = "/api/host/v1/definitions" + query
const view = {
  viewId: "shop.order_totals", from: "shop.Order", defaultLimit: 1, maxLimit: 20,
  select: [
    { name: "order_no", ty: { kind: "int" } }, { name: "amount", ty: { kind: "decimal" } },
    { name: "items", ty: { kind: "int" } }, { name: "paid", ty: { kind: "bool" } },
    { name: "memo", ty: { kind: "option", inner: { kind: "text" } } },
  ],
}
const path = "/api/host/v1/views/" + view.viewId + query + "&limit=1"
const owner = { name: view.from }
function catalog(views: unknown[] = [view], scope = { orgId: me.organization.id, environmentId: "dev" }, objectType = owner) {
  const payload = { objectType, extensions: { "norn.v2/1.0.0": { object: objectType, views } } }
  return { version: 3, receiptSha256: "a".repeat(64), admitted: true, artifacts: [{ lifecycle: "draft", scope, payload }] }
}
const row = { paid: false, items: 0, order_no: 1, amount: "12.00", memo: null }
const answer = { viewId: view.viewId, snapshotVersion: 17, rows: [row], limit: 1,
  fieldMarkings: { amount: ["internal"] }, revealPurposes: { amount: ["accounting"] } }

function session(...replies: unknown[]) {
  const paths: string[] = []
  const send = async (url: string, init: RequestInit) => {
    paths.push(url)
    expect(init).toEqual({ credentials: "same-origin", cache: "no-store", redirect: "error",
      ...(url === "/api/me" ? {headers:{"x-norn-session-projection":"1"}} : {}) })
    const reply = replies.shift()
    if (reply === undefined) throw Error("Unexpected request")
    return reply instanceof Response ? reply : Response.json(reply)
  }
  const work = (expected = scopePin(), saved = false, details = true) => installedWork(send,expected,saved,details)
  return { paths, work, purchases: async (expected = scopePin()) => (await work(expected)).snapshot,
    read: (id = "", pin = "", user = identity) => installedViews(send, id, pin, user),
    page: (id = "", pin = "", scope = scopePin()) => viewPage(send, id, pin, scope) }
}

function purchasingCatalog(from = "purchasing.Order", kind = "int") {
  return catalog(purchasingViews(from,kind),undefined,{name:from})
}

test("Work chooses available session pages after matching the full scope and installed catalog", async () => {
  const unavailable = () => new Response(null,{status:403})
  const saved = {id:"team",title:"Team",kind:"dashboard",lifecycle:"active"}
  const probe = (list:unknown) => session(me,catalog(),list,me).work(scopePin(),true)
  const hidden = {catalog:false,saved:false,snapshot:undefined}
  expect(await session(me,unavailable(),me).work()).toEqual(hidden)
  expect(await session(me,new Response(null,{status:404}),me).work()).toEqual(hidden)
  expect(await probe({items:[saved]})).toEqual({...hidden,catalog:true,saved:true})
  for (const list of [unavailable(),{items:[]},{items:[{...saved,lifecycle:"draft"}]},{items:[saved,saved]}])
    expect(await probe(list)).toEqual({...hidden,catalog:true})
  const other = session(me)
  await expect(other.work(scopePin({...me,environmentId:"prod"}))).rejects.toThrow("Workspace changed")
  expect(other.paths).toEqual(["/api/me"])
  await expect(session().work("")).rejects.toThrow("Missing workspace")
})

test("purchasing page admission checks the selected aggregates and grouping", async () => {
  for (const change of [{groupBy:["customer"]},{joins:[{}]},{access:"purchasing.other"},{filter:{}},{filter:null},
    {select:purchasingViews()[0]!.select.map(column=>column.name !== "total" ? column :
      {...column,value:{kind:"aggregate",fun:"sum",path:{property:"received"}}})}]) {
    const [balances,open] = purchasingViews()
    const denied = session(me,catalog([{...balances,...change},open],undefined,{name:"purchasing.Order"}),me)
    expect(await denied.purchases()).toBeUndefined()
    expect(denied.paths).toEqual(["/api/me",defs,"/api/me"])
  }
})

test("unrelated and incomplete catalogs never request orders or their totals", async () => {
  const [totals,outstanding] = purchasingViews()
  for (const filter of [null,{}, {ruleId:"purchasing.outstanding.filter"},
    {...outstanding!.filter, slice:[{objectType:"purchasing.Order",name:"fake",key:"triggerObject"}]}]) {
    const hidden = session(me,catalog([totals,{...outstanding,filter}],undefined,{name:"purchasing.Order"}),me)
    expect(await hidden.purchases()).toBeUndefined()
    expect(hidden.paths).toEqual(["/api/me",defs,"/api/me"])
  }
  const incomplete = purchasingCatalog()
  incomplete.artifacts[0]!.payload.extensions["norn.v2/1.0.0"].views.pop()
  for (const definitions of [catalog(),catalog([]),incomplete,purchasingCatalog("shop.Order"),purchasingCatalog(undefined,"text")]) {
    const data = session(me,definitions,me)
    expect(await data.purchases()).toBeUndefined()
    expect(data.paths).toEqual(["/api/me",defs,"/api/me"])
  }
  const other = session(me)
  await expect(other.purchases("other")).rejects.toThrow("Workspace changed")
  expect(other.paths).toEqual(["/api/me"])
  await expect(session(me,catalog(),{...me,environmentId:"prod"}).purchases()).rejects.toThrow("Workspace changed")
})

test("purchasing needs a consistent admitted catalog, permitted rows and a current membership", async () => {
  const definitions = purchasingCatalog()
  const orders = {objectType:"purchasing.Order",records:[],total:{count:0,approximate:false},next:null,quarantineCount:0}
  const balances = {viewId:"purchasing.balances",snapshotVersion:1,limit:1,rows:[{orders:0,total:0,received:0}]}
  const open = {viewId:"purchasing.outstanding",snapshotVersion:1,limit:1,rows:[{unpaid:0}]}
  const data = session(me,definitions,balances,open,orders,definitions,me)
  expect(await data.purchases()).toEqual({rows:[],currency:"USD",total:0,received:0,unpaid:0})
  const scoped = "?limit=1&"+query.slice(1)
  const summary = ["/api/me",defs,"/api/host/v1/views/purchasing.balances"+scoped,"/api/host/v1/views/purchasing.outstanding"+scoped]
  expect(data.paths).toEqual([...summary,"/api/host/v1/objects/purchasing.Order?limit=200&"+query.slice(1),defs,"/api/me"])
  const directory = session(me,definitions,balances,open,definitions,me)
  expect(await directory.work(scopePin(),false,false)).toEqual({catalog:true,saved:false,purchases:true,snapshot:undefined})
  expect(directory.paths).toEqual([...summary,defs,"/api/me"])
  for (const changed of [catalog(),{...definitions,receiptSha256:"b".repeat(64)}])
    await expect(session(me,definitions,balances,open,orders,changed).purchases()).rejects.toThrow("View definitions changed")
  const foreign = {...me,environmentId:"prod"}
  await expect(session(me,definitions,balances,open,orders,definitions,foreign).purchases()).rejects.toThrow("Workspace changed")
  for (const status of [403,409,413,422]) {
    const hidden = session(me,definitions,new Response(null,{status}),open,definitions,me)
    expect(await hidden.work()).toEqual({catalog:true,saved:false,snapshot:undefined})
    expect(hidden.paths).toEqual([...summary,defs,"/api/me"])
  }
  const over = {...balances,rows:[{orders:201,total:201,received:201}]}
  const hidden = session(me,definitions,over,open,definitions,me)
  expect(await hidden.work()).toEqual({catalog:true,saved:false,snapshot:undefined})
  expect(hidden.paths).toEqual([...summary,defs,"/api/me"])
  await expect(session(me,definitions,over,open,definitions,foreign).work()).rejects.toThrow("Workspace changed")
  for (const incomplete of [{...orders,next:"cursor"},new Response(null,{status:403})])
    expect(await session(me,definitions,balances,open,incomplete,definitions,me).purchases()).toBeUndefined()
  expect(await session(me,definitions,balances,{...open,snapshotVersion:2},definitions,me).work())
    .toEqual({catalog:true,saved:false,snapshot:undefined})
  await expect(session(me,definitions,balances,new Response(null,{status:503})).purchases()).rejects.toThrow()
})

test("protected or invalid purchasing data leaves unrelated views available only after fresh authorization",async()=>{
  const base = purchasingCatalog()
  const definitions = {...base,artifacts:[...base.artifacts,...catalog().artifacts]}
  const balances = {viewId:"purchasing.balances",snapshotVersion:1,limit:1,rows:[{orders:1,total:10,received:0}]}
  const open = {viewId:"purchasing.outstanding",snapshotVersion:1,limit:1,rows:[{unpaid:1}]}
  const order = {scope:"a b/dev",objectType:"purchasing.Order",id:"ORD-1",version:1,withheld:false,withheldProperties:[]}
  const records = (fields:object) => ({objectType:order.objectType,records:[{...order,...fields}],total:{count:1,approximate:false},next:null,quarantineCount:0})
  const read = (fields:object, end:object = definitions, current:object = me) =>
    session(me,definitions,balances,open,records(fields),end,current).work()
  for (const hidden of [{withheld:true,version:null,values:null},{withheldProperties:["amount"]},{masked:{amount:{mode:"refuse"}}},{suppressed:true}])
    expect(await read(hidden)).toEqual({catalog:true,saved:false,snapshot:undefined})
  await expect(read({withheld:true},catalog())).rejects.toThrow("View definitions changed")
  await expect(read({withheld:true},definitions,{...me,environmentId:"prod"})).rejects.toThrow("Workspace changed")
  await expect(read({withheld:true,scope:"elsewhere/dev"})).rejects.toThrow("Invalid order")
  for (const invalid of [{},{masked:[]},{values:{}},{values:{amount:1.5}}])
    expect(await read(invalid)).toEqual({catalog:true,saved:false,snapshot:undefined})
  const mixed = {...records({}),records:[{...order,withheld:true},{...order,scope:"elsewhere/dev"}],total:{count:2,approximate:false}}
  await expect(session(me,definitions,balances,open,mixed).work()).rejects.toThrow("Invalid order")
  expect(await session(me,definitions,new Response("{"),open,definitions,me).work())
    .toEqual({catalog:true,saved:false,snapshot:undefined})
  await expect(session(me,definitions,new Response("{"),open,definitions,{...me,user:{id:"other"}}).work())
    .rejects.toThrow("Workspace changed")
})

test("the session directory searches only admitted view metadata and pages without opening a record", async () => {
  const views = Array.from({length:53},(_,i)=>({...view,viewId:"orders.totals_"+i}))
  const source = session(me,catalog(views),me)
  const [index] = await source.page("","")
  const choices = index!.choices
  expect(choices).toHaveLength(53)
  const empty = reviewLookup(choices,"")
  expect(empty.hits.at(-1)?.pageStart).toBe(48)
  expect(reviewLookup(choices,"totals ٤٧").hits.map(hit=>hit.id)).toEqual(["orders.totals_47"])
  expect(reviewLookup(choices,"memo").hits).toEqual([])
  expect(source.paths).toEqual(["/api/me",defs,"/api/me"])
  await expect(session(me,catalog(views),{...me,environmentId:"test"}).page("","")).rejects.toThrow("Workspace changed")
})

async function discover() {
  const index = session(me, catalog(), me)
  const [page] = await index.read()
  expect(index.paths).toEqual(["/api/me", defs, "/api/me"])
  expect(page?.choices).toEqual([{ id: view.viewId, label: "Order totals", from: view.from }])
  expect(page?.rows).toEqual([])
  return page!.pin
}

test("discard installed rows when the current grant revision changes or disappears", async () => {
  const projection = (revision:string) => ({...me,sessionBinding:{revision,authMethod:"password"}})
  const one=projection("1".repeat(64)), two=projection("2".repeat(64))
  const [index] = await session(one,catalog(),one).read()
  const pin = index!.pin
  await expect(session(one,catalog(),two).read()).rejects.toThrow("Workspace changed")
  for (const changed of [two,me]) {
    const before = session(changed)
    await expect(before.read(view.viewId,pin)).rejects.toThrow("Workspace changed")
    expect(before.paths).toEqual(["/api/me"])
    await expect(session(one,catalog(),answer,catalog(),changed).read(view.viewId,pin)).rejects.toThrow("Workspace changed")
  }
  for (const sessionBinding of [null,{},two.sessionBinding.revision,{...two.sessionBinding,authMethod:"invalid"},
      {...one.sessionBinding,revision:"short"},{...one.sessionBinding,roles:["buyer"]}])
    await expect(session({...me,sessionBinding}).read()).rejects.toThrow("Invalid account session revision")
})

test("discover without querying rows, then read one bounded, ordered and labelled snapshot", async () => {
  const pin = await discover()
  const raw = JSON.stringify(answer).replace('"order_no":1', '"order_no":9007199254740993').replace('"12.00"', "0.010")
  const data = session(me, catalog(), new Response(raw), catalog(), me)
  const [page] = await data.read(view.viewId, pin)
  expect(data.paths).toEqual(["/api/me", defs, path, defs, "/api/me"])
  expect(page).toMatchObject({ version: "3", snapshot: "17", denied: false, limit: 1, atLimit: true, pin })
  const fields = page!.rows[0]!.fields
  expect(fields.map(f => f.value)).toEqual(["9007199254740993", "0.010", "0", "false", ""])
  expect(fields.map(f => f.missing)).toEqual([false, false, false, false, true])
  expect(fields[1]).toMatchObject({ id: "amount", markings: "internal", purposes: "accounting" })
  const empty = session(me, catalog(), { ...answer, rows: [] }, catalog(), me)
  expect((await empty.read(view.viewId, pin))[0]).toMatchObject({ rows: [], denied: false, atLimit: false })
  expect((await session(me, catalog([]), me).read())[0]?.choices).toEqual([])
})

test("reject malformed or ambiguous definitions and unknown selections before reading data", async () => {
  const pin = await discover()
  for (const invalid of [
    { ...catalog(), admitted: false }, { ...catalog(), receiptSha256: "" }, catalog([view, view]),
    catalog([view], { orgId: "other", environmentId: "dev" }), catalog([{ ...view, from: "shop.Invoice" }]),
    catalog([{ ...view, select: [...view.select, view.select[0]] }]), catalog([{ ...view, defaultLimit: 21 }]),
  ]) {
    const data = session(me, invalid, me)
    await expect(data.read()).rejects.toThrow()
    expect(data.paths).toEqual(["/api/me", defs])
  }
  for (const [id, scope] of [["../shop.Order", pin], ["shop.unknown", pin], [view.viewId, ""], ["", pin]] as const) {
    const data = session(me, catalog())
    await expect(data.read(id, scope)).rejects.toThrow()
    expect(data.paths.every(p => p === "/api/me" || p === defs)).toBe(true)
  }
})

test("withhold results if the viewer, membership, environment or definition receipt changes", async () => {
  const pin = await discover()
  for (const changed of [
    { ...me, user: { id: "other" } }, { ...me, environmentId: "prod" },
    { ...me, organization: { ...me.organization, role: "viewer" } },
    { ...me, organization: { ...me.organization, id: "other" } },
  ]) {
    const before = session(changed)
    await expect(before.read(view.viewId, pin)).rejects.toThrow("Workspace changed")
    expect(before.paths).toEqual(["/api/me"])
    await expect(session(me, catalog(), answer, catalog(), changed).read(view.viewId, pin)).rejects.toThrow("Workspace changed")
  }
  for (const changed of [{ ...catalog(), receiptSha256: "b".repeat(64) }, { ...catalog(), version: 4 }]) {
    await expect(session(me, changed).read(view.viewId, pin)).rejects.toThrow("selection changed")
    await expect(session(me, catalog(), answer, changed, me).read(view.viewId, pin)).rejects.toThrow("definitions changed")
  }
  await expect(session(me).read("", "", JSON.stringify(["reader", "a b", "other"]))).rejects.toThrow("Session changed")
  for (const status of [401, 404, 409, 500]) {
    const denied = Response.json(answer, { status })
    await expect(session(me, catalog(), denied).read(view.viewId, pin)).rejects.toThrow("Dashboard unavailable")
  }
})

test("distinguish a declared but forbidden view from no rows, stale access or an unavailable catalog", async () => {
  const pin = await discover()
  const forbidden = () => Response.json({ ...answer, reason: "hidden" }, { status: 403 })
  const data = session(me, catalog(), forbidden(), catalog(), me)
  const [page] = await data.read(view.viewId, pin)
  expect(data.paths).toEqual(["/api/me", defs, path, defs, "/api/me"])
  expect(page).toEqual({ id: view.viewId, pin, version: "3", denied: true, choices: [], from: view.from,
    snapshot: "", rows: [], limit: 0, atLimit: false, locked: "", until: "", hideAfter: 0 })
  await expect(session(me, forbidden()).read()).rejects.toThrow("Dashboard unavailable")
  await expect(session(forbidden()).read()).rejects.toThrow("Dashboard unavailable")
  const other = { ...me, environmentId: "other" }
  await expect(session(me, catalog(), forbidden(), catalog(), other).read(view.viewId, pin)).rejects.toThrow("Workspace changed")
  const stale = { ...catalog(), version: 5 }
  await expect(session(me, catalog(), forbidden(), stale).read(view.viewId, pin)).rejects.toThrow("definitions changed")
})

test("never display unprojected, oversized, malformed or differently marked responses", async () => {
  const pin = await discover()
  for (const invalid of [
    { viewId: "shop.other" }, { limit: 2 }, { snapshotVersion: -1 }, { fieldMarkings: { foreign: [] } },
    { revealPurposes: { amount: [false] } }, { rows: [row, row] }, { rows: [{ ...row, extra: true }] },
    { rows: [{ ...row, items: null }] }, { rows: [{ ...row, paid: 0 }] }, { rows: [{ ...row, amount: ["10"] }] },
  ]) {
    const data = session(me, catalog(), { ...answer, ...invalid }, catalog(), me)
    await expect(data.read(view.viewId, pin)).rejects.toThrow()
    expect(data.paths).toEqual(["/api/me", defs, path])
  }
})

const scopedMe = { ...me, sessionBinding: { revision: "1".repeat(64), authMethod: "password" } }
const scopedPin = scopePin(scopedMe)

test("direct generic view pages agree with in-app navigation and isolate row keys across edits and environments", async () => {
  const directSession = session(scopedMe, catalog(), answer, catalog(), scopedMe)
  const [direct] = await directSession.page(view.viewId, "", scopedPin)
  expect(directSession.paths).toEqual(["/api/me", defs, path, defs, "/api/me"])
  expect(direct).toMatchObject({ id: view.viewId, version: "3", denied: false, review: false, writable: false, snapshot: "17" })
  expect(direct?.rows).toHaveLength(1)
  const key = direct!.rows[0]!.key
  expect(key).toMatch(/^[a-f0-9]{64}$/)

  const indexSession = session(scopedMe, catalog(), scopedMe)
  const [index] = await indexSession.page("", "", scopedPin)
  expect(indexSession.paths).toEqual(["/api/me", defs, "/api/me"])
  const navSession = session(scopedMe, catalog(), answer, catalog(), scopedMe)
  const [inApp] = await navSession.page(view.viewId, index!.pin, scopedPin)
  expect(navSession.paths).toEqual(["/api/me", defs, path, defs, "/api/me"])
  expect(direct).toEqual(inApp)

  const [refreshed] = await session(scopedMe, catalog(), { ...answer, snapshotVersion: 18 }, catalog(), scopedMe)
    .page(view.viewId, "", scopedPin)
  expect(refreshed?.snapshot).toBe("18")
  expect(refreshed?.rows[0]?.key).toBe(key)
  const keys = new Set([key])
  for (const changed of [{ ...row, amount: "12.01" }, { ...row, memo: "" }]) {
    const [updated] = await session(scopedMe, catalog(), { ...answer, rows: [changed] }, catalog(), scopedMe)
      .page(view.viewId, "", scopedPin)
    expect(updated?.snapshot).toBe(direct!.snapshot)
    expect(updated?.rows).toHaveLength(1)
    expect(keys.has(updated!.rows[0]!.key)).toBe(false)
    keys.add(updated!.rows[0]!.key)
  }

  const prodMe = { ...scopedMe, environmentId: "prod" }
  const prodPin = scopePin(prodMe)
  const prodQuery = "?orgId=a%20b&environmentId=prod"
  const prodDefs = "/api/host/v1/definitions" + prodQuery
  const prodPath = "/api/host/v1/views/" + view.viewId + prodQuery + "&limit=1"
  const prodCatalog = catalog([view], { orgId: me.organization.id, environmentId: "prod" })
  const prodSession = session(prodMe, prodCatalog, answer, prodCatalog, prodMe)
  const [prod] = await prodSession.page(view.viewId, "", prodPin)
  expect(prodSession.paths).toEqual(["/api/me", prodDefs, prodPath, prodDefs, "/api/me"])
  expect(prod?.pin).not.toBe(direct!.pin)
  expect(keys.has(prod!.rows[0]!.key)).toBe(false)

  const crossPin = session()
  await expect(crossPin.page(view.viewId, direct!.pin, prodPin)).rejects.toThrow("Workspace changed")
  expect(crossPin.paths).toEqual([])
  const foreignCatalog = session(scopedMe, prodCatalog)
  await expect(foreignCatalog.page(view.viewId, "", scopedPin)).rejects.toThrow()
  expect(foreignCatalog.paths).toEqual(["/api/me", defs])
})

test("direct generic view pages refuse changed scope, membership or definitions without leaking prior selections", async () => {
  const [direct] = await session(scopedMe, catalog(), answer, catalog(), scopedMe).page(view.viewId, "", scopedPin)
  const priorKey = direct!.rows[0]!.key

  const missing = session()
  await expect(missing.page(view.viewId, "", "")).rejects.toThrow("Missing view scope")
  expect(missing.paths).toEqual([])

  for (const changed of [
    { ...scopedMe, organization: { ...scopedMe.organization, id: "other" } },
    { ...scopedMe, environmentId: "prod" },
    { ...scopedMe, user: { id: "other" } },
    { ...scopedMe, sessionBinding: { revision: "2".repeat(64), authMethod: "password" } },
    me,
  ]) {
    const before = session(changed)
    await expect(before.page(view.viewId, "", scopedPin)).rejects.toThrow("Workspace changed")
    expect(before.paths).toEqual(["/api/me"])
    const during = session(scopedMe, catalog(), answer, catalog(), changed)
    await expect(during.page(view.viewId, "", scopedPin)).rejects.toThrow("Workspace changed")
    expect(during.paths).toEqual(["/api/me", defs, path, defs, "/api/me"])
  }

  for (const [next, message] of [
    [{ ...scopedMe, organization: { ...scopedMe.organization, role: "viewer" } }, "Workspace changed"],
    [new Response(null, { status: 403 }), "Dashboard unavailable"],
  ] as const) {
    const paths: string[] = []
    let active: unknown = scopedMe
    const send = async (url: string, init: RequestInit) => {
      paths.push(url)
      expect(init).toEqual({ credentials: "same-origin", cache: "no-store", redirect: "error",
        ...(url === "/api/me" ? { headers: { "x-norn-session-projection": "1" } } : {}) })
      if (url === "/api/me") return active instanceof Response ? active.clone() : Response.json(active)
      if (url === defs) return Response.json(catalog())
      if (url === path) {
        active = next
        return Response.json(answer)
      }
      throw Error("Unexpected request")
    }
    await expect(viewPage(send, view.viewId, "", scopedPin)).rejects.toThrow(message)
    expect(paths).toEqual(["/api/me", defs, path, defs, "/api/me"])
    await expect(viewPage(send, view.viewId, "", scopedPin)).rejects.toThrow(message)
    expect(paths).toEqual(["/api/me", defs, path, defs, "/api/me", "/api/me"])
  }

  const forbidden = () => Response.json({ ...answer, reason: "hidden" }, { status: 403 })
  const [deniedDirect] = await session(scopedMe, catalog(), forbidden(), catalog(), scopedMe).page(view.viewId, "", scopedPin)
  expect(deniedDirect).toEqual({ id: view.viewId, pin: direct!.pin, version: "3", denied: true, from: view.from,
    heading: "Order totals", type: "Order", incomplete: false, review: false, writable: false, canSubmit: false, canDecide: false, choices: [], snapshot: "", rows: [], limit: 0, atLimit: false, locked: "", until: "", hideAfter: 0 })
  const [deniedSelected] = await session(scopedMe, catalog(), forbidden(), catalog(), scopedMe).page(view.viewId, direct!.pin, scopedPin)
  expect(deniedSelected).toEqual(deniedDirect)
  const deniedDefs = session(scopedMe, forbidden())
  await expect(deniedDefs.page(view.viewId, "", scopedPin)).rejects.toThrow("Dashboard unavailable")
  expect(deniedDefs.paths).toEqual(["/api/me", defs])

  const nextReceipt = { ...catalog(), receiptSha256: "b".repeat(64) }
  const nextVersion = { ...catalog(), version: 4 }
  for (const changed of [nextReceipt, nextVersion]) {
    const stale = session(scopedMe, changed)
    await expect(stale.page(view.viewId, direct!.pin, scopedPin)).rejects.toThrow("View selection changed")
    expect(stale.paths).toEqual(["/api/me", defs])
    const during = session(scopedMe, catalog(), answer, changed)
    await expect(during.page(view.viewId, "", scopedPin)).rejects.toThrow("View definitions changed")
    expect(during.paths).toEqual(["/api/me", defs, path, defs])
  }
  await expect(session(scopedMe, catalog(), forbidden(), nextVersion).page(view.viewId, "", scopedPin)).rejects.toThrow("View definitions changed")

  const removed = session(scopedMe, catalog([]))
  await expect(removed.page(view.viewId, "", scopedPin)).rejects.toThrow("View unavailable")
  expect(removed.paths).toEqual(["/api/me", defs])

  const narrowed = { ...catalog([{ ...view, select: view.select.slice(0, 4) }]), version: 4, receiptSha256: "b".repeat(64) }
  const { memo: _, ...narrowRow } = row
  const [redefined] = await session(scopedMe, narrowed, { ...answer, rows: [narrowRow] }, narrowed, scopedMe).page(view.viewId, "", scopedPin)
  expect(redefined?.pin).not.toBe(direct!.pin)
  expect(redefined?.rows[0]?.key).not.toBe(priorKey)
})

test("render quantities with their unit and list, record and json columns as exact text", async () => {
  const pin = await discover()
  const measured = { ...view, select: [
    { name: "weight", ty: { kind: "quantity", amount: { kind: "decimal", scale: 3 }, unit: { system: "ucum", code: "kg" } } },
    { name: "length", ty: { kind: "decimal", scale: 1, unit: { system: "qudt", code: "unit:M" } } },
    { name: "tags", ty: { kind: "list", elem: { kind: "enum", values: ["fragile", "cold_chain"] }, maxLen: 4 } },
    { name: "dims", ty: { kind: "record", members: { depth: { kind: "int" }, on_hand: { kind: "option", inner: { kind: "decimal", unit: { system: "ucum", code: "kg" } } } } } },
    { name: "extra", ty: { kind: "json-ext" } },
  ] }
  const row = { weight: "1250.500", length: 2.5, tags: ["fragile", "cold_chain"], dims: { depth: 9007199254740993, on_hand: null },
    extra: { batch: 12345678901234567890, ok: true } }
  const raw = JSON.stringify({ ...answer, fieldMarkings: {}, revealPurposes: {}, rows: [row] })
    .replace('"depth":9007199254740992', '"depth":9007199254740993').replace("12345678901234567000", "12345678901234567890")
  const data = session(me, catalog([measured]), new Response(raw), catalog([measured]), me)
  const fields = (await data.read(view.viewId, pin))[0]!.rows[0]!.fields
  expect(fields.map(f => f.display)).toEqual(["1,250.500\u00a0kg", "2.5\u00a0M", "Fragile, Cold chain",
    "Depth: 9,007,199,254,740,993; On hand: ", '{"batch":12345678901234567890,"ok":true}'])
  expect(fields.map(f => f.value)).toEqual(["1250.500", "2.5", '["fragile","cold_chain"]',
    '{"depth":9007199254740993,"on_hand":null}', '{"batch":12345678901234567890,"ok":true}'])
  for (const value of [["a", "b", "c", "d", "e"], [1], { depth: 1 }])
    for (const name of ["tags", "dims"]) {
      const bad = JSON.stringify({ ...answer, fieldMarkings: {}, revealPurposes: {}, rows: [{ ...row, [name]: value }] })
      await expect(session(me, catalog([measured]), new Response(bad)).read(view.viewId, pin)).rejects.toThrow("Unsupported view value")
    }
})
