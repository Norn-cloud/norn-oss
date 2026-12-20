import { domainPath } from "./work-sources.ts"
import { nativeCli } from "./native-cli.ts"
import { createHash } from "node:crypto"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join, resolve } from "node:path"
import { isDeepStrictEqual } from "node:util"
import { cashDesk, chart, columns, heading, note, orders as orderTable, present, review, row, screen } from "../exact/screens.ts"
import { uiLimits, validateLimits } from "../exact/cardinality.ts"

type Plan = ReturnType<typeof screen>
type Transition = { base: number; parent: number; revision: number; mode: "apply" | "merge" }
type Select = { name: string; value: {kind: string; fun: string; path?: {property: string}}; ty: {kind:string} }
type Step = {id:number; op:{kind:string; fun?:string; lhs?:number; rhs?:number; path?:{alias:string;property:string}}}
type Filter = {program:{body:{lets:Step[]; result:number}}; slice:{name:string;objectType:string}[]}
type View = { viewId: string; access: string; from: string; select: Select[]; filter?: Filter; groupBy?: unknown }
type Definition = {
  object?: {name: string; scope: string[]; properties: Record<string,{ type:{kind:string}; markings?:unknown }> }
  views?: View[]
  action?: {access: string; timezone?:string; scope:string[]; contract:{ actionId:string; bindings: unknown[] }; inputSchema: Record<string,{kind:string}>}
  access?: {policyId:string; roles?:string[]; grants?:Record<string,string[]>}
}
type Artifact = { artifactId:string; payload:{ extensions?:Record<string,Definition> } }

export function hash(value: unknown) {
  return createHash("sha256").update(JSON.stringify(value)).digest("hex")
}

function sourceTree(dir:string) {
  return resolve(dir) === resolve(import.meta.dir,"../exact")
}

export function uiPack(dir: string) {
  return sourceTree(dir)
    ? resolve(dir,"../../../packs/studio-ui") : join(dir,"studio-ui")
}

function run(args: string[], cwd?:string) {
  const binary = nativeCli()
  const result = Bun.spawnSync([binary, ...args, "--org", "local", "--env", "dev"], {...(cwd ? {cwd} : {}),timeout: 10000})
  if (result.exitCode !== 0) {
    const code = /refused \(\d+\) ([a-z0-9._]+):/i.exec(result.stdout.toString() + result.stderr.toString())?.[1]
    throw Error("Native admission refused" + (code ? " (" + code + ")" : ""))
  }
  return JSON.parse(result.stdout.toString())
}

function compiled<T>(artifacts: Artifact[], use: (file: string) => T) {
  const dir = mkdtempSync(join(tmpdir(), "studio-check-"))
  try {
    const path = join(dir, "definitions.json")
    writeFileSync(path, JSON.stringify(artifacts), {mode:0o600})
    return use(path)
  } finally { rmSync(dir, {recursive:true, force:true}) }
}

function entry(program: Artifact[], actionId: string, objectType: string) {
  const definition = (id: string) => program.find(a => a.artifactId === id)?.payload.extensions?.["norn.v2/1.0.0"]
  const action = definition(actionId + ".action")?.action
  const policy = definition(action?.access + ".policy")?.access
  const scope = ["org","environment"]
  if (action?.contract.actionId !== actionId || !action.access || policy?.policyId !== action.access ||
    !isDeepStrictEqual(policy.roles,["designer"]) || !isDeepStrictEqual(action.scope,scope) ||
    !isDeepStrictEqual(definition(objectType + ".entity")?.object?.scope,scope) ||
    !isDeepStrictEqual(action.contract.bindings,[{ mode:"produce",name:"change",objectType }]))
    throw Error("Invalid Studio catalog binding " + actionId)
  const ids = new Set([actionId + ".action", objectType + ".entity", action.access + ".policy", "canon.Catalog.entity"])
  const artifacts = program.filter(a => ids.has(a.artifactId))
  if (artifacts.length !== ids.size) throw Error("Incomplete Studio catalog entry " + actionId)
  return artifacts
}

export function load(dir: string, name: string, selector?: { actionId: string; objectType: string }) {
  const finance = name === "cash-desk" || name === "receivables"
  const domain = name === "purchasing" || name === "drawer" || finance
  const file = domain ? domainPath(dir,name) : "exact"
  const owner = finance ? resolve(dirname(file),"..") : uiPack(dir)
  const program: Artifact[] = run(["compile",file],owner)
  const artifacts = selector ? entry(program,selector.actionId,selector.objectType) : program
  if (!Array.isArray(artifacts) || !artifacts.length) throw Error("No compiled definitions")
  const checked = compiled(artifacts, file => run(["check", "--artifacts", file,
    ...(finance || name === "pack" ? ["--foundation","--strict-anchoring","--forbid-structural-duplicates"] : []), "--format", "compact"],owner))
  if (checked.admitted !== true || !/^[a-f0-9]{64}$/.test(checked.receiptSha256))
    throw Error("Unadmitted catalog")
  const laws = checked.lawHonestySummary
  if (name === "screen-change" && (!laws?.total || laws.total < 23 || laws.byEnforcement?.enforced !== laws.total))
    throw Error("Missing screen law enforcement")
  if (name === "pack") {
    if (checked.anchoringSummary?.total !== 0) throw Error("Unanchored Studio catalog")
    const ids = new Set(artifacts.map(artifact => artifact.artifactId))
    for (const action of ["admit","configure_shell","configure_explorer","configure_bindings","configure_panels","configure_agents","admit_work_page","configure_segments","observe_control"]) {
      if (!ids.has("studio." + action + ".action")) throw Error("Missing UI action " + action)
    }
    if (!laws?.total || laws.total < 113 || laws.byEnforcement?.enforced !== laws.total)
      throw Error("Missing UI pack enforcement")
  }
  const reachability = checked.featureReachabilitySummary
  const assurance = reachability?.admissionReceiptSha256 === checked.receiptSha256
    ? reachability : { status: "unavailable", semanticCoverage: "unknown" }
  return { artifacts, receipt: String(checked.receiptSha256), laws:checked.lawHonestySummary, assurance }
}

export function checkBindings(artifacts: Artifact[], drawer: boolean) {
  const scope = ["org","environment"]
  function requireBinding(ok: unknown, id: string): asserts ok {
    if (!ok) throw Error("Missing or incompatible screen binding " + id)
  }
  function definition(id: string) {
    const matches = artifacts.filter(a => a.artifactId === id)
    const result = matches[0]?.payload.extensions?.["norn.v2/1.0.0"]
    requireBinding(matches.length === 1 && result, id)
    return result
  }
  function action(id: string, access: string, role: string, mode: string, name: string, objectType: string, inputs: Record<string,string>) {
    const def = definition(id + ".action").action
    const policy = definition(access + ".policy").access
    requireBinding(policy?.policyId === access && isDeepStrictEqual(policy.roles,[role]) && def?.access === access && isDeepStrictEqual(def.scope,scope) &&
      def.contract.actionId === id && isDeepStrictEqual(def.contract.bindings, [{mode,name,objectType}]) &&
      isDeepStrictEqual(Object.keys(def.inputSchema).sort(), Object.keys(inputs).sort()) &&
      Object.entries(inputs).every(([key,kind]) => def.inputSchema[key]?.kind === kind), id)
  }
  const order = definition("purchasing.Order.entity")
  requireBinding(order.object?.name === "purchasing.Order" && isDeepStrictEqual(order.object.scope,scope), "purchasing.Order")
  const unpaid = order.views?.find(v => v.viewId === "purchasing.outstanding")?.filter
  const body = unpaid?.program.body
  const predicate = body?.lets.find(step => step.id === body.result)?.op
  function reads(id:number | undefined, field:string) {
    const op = body?.lets.find(step => step.id === id)?.op
    return op?.kind === "read" && op.path?.property === field && op.path.alias === unpaid?.slice[0]?.name
  }
  requireBinding(unpaid?.slice.length === 1 && unpaid.slice[0]?.objectType === order.object.name &&
    predicate?.kind === "bin" && predicate.fun === "lt" && reads(predicate.lhs,"received") &&
    reads(predicate.rhs,"amount"),"outstanding.filter")
  for (const [field,kind] of Object.entries({amount:"int", received:"int", reported:"int", flagged:"bool",
    customer:"text", reference:"text", currency:"enum", placed:"date"})) {
    const property = order.object.properties[field]
    requireBinding(property?.type.kind === kind && !property.markings, field)
  }
  function aggregate(id: string, field: string, fun: string, property?: string) {
    const candidates = order.views?.filter(v => v.viewId === "purchasing." + id)
    const view = candidates?.[0]
    const columns = view?.select.filter(s => s.name === field)
    const column = columns?.[0]
    requireBinding(candidates?.length === 1 && view?.access === "purchasing.review" &&
      view.from === "purchasing.Order" && view.groupBy === undefined && !!view.filter === (id === "outstanding") &&
      columns?.length === 1 && column?.ty.kind === "int" && column.value.kind === "aggregate" &&
      column.value.fun === fun && column.value.path?.property === property, id + "." + field)
  }
  aggregate("balances","total","sum","amount")
  aggregate("balances","received","sum","received")
  aggregate("balances","orders","count")
  aggregate("outstanding","unpaid","count")
  action("purchasing.set_flag","purchasing.review","buyer","pin","order","purchasing.Order",{flagged:"bool"})
  if (drawer) action("treasury.open_drawer","treasury.cash_office","cashier","produce","drawer","treasury.Float",{id:"text",currency:"enum"})
}

function fields(plan: Plan) {
  const layout = plan.blocks.flatMap(band => {
    const pair = band.kind === "columns"
    return (pair ? band.children : [band]).map((block,index) => ({
      kind:block.kind, place:pair ? index === 0 ? "left" : "right" : "single",
      label:block.kind === "heading" || block.kind === "note" ? block.text : "",
      filter:block.kind === "orders" ? block.filter : "none",
      keys:block.kind === "row" ? block.keys : [],
    } as const))
  })
  return {screen:plan.id, title:plan.title, accent:plan.accent, layout}
}

function project(change: ReturnType<typeof fields>) {
  function leaf(block:typeof change.layout[number]) {
    switch (block.kind) {
      case "chart": return chart()
      case "drawer": return cashDesk()
      case "note": return note(block.label)
      case "heading": return heading(block.label)
      case "row": return row(...block.keys)
      case "review": return review()
      case "orders":
        if (block.filter === "none") throw Error("Missing table filter")
        return orderTable(block.filter)
    }
  }
  const bands: Plan["blocks"] = []
  for (let i=0;i<change.layout.length;i++) {
    const block = change.layout[i]!
    if (block.place === "single") bands.push(leaf(block))
    else {
      const right = change.layout[++i]
      if (block.place !== "left" || right?.place !== "right") throw Error("Invalid column pairing")
      bands.push(columns(leaf(block),leaf(right)))
    }
  }
  return screen(change.screen,change.title,change.accent,...bands)
}

function perform<T>(policy: ReturnType<typeof load>, namespace:string, action:string, object:string, facts:T) {
  const key = hash(facts)
  const id = namespace + "." + action
  const result = compiled(policy.artifacts, file => run(["perform",id,"--artifacts",file,
    "--actor","preview-author","--role","designer","--idempotency-key",key,
    "--input", JSON.stringify({ids:{change:key},input:{...facts,id:key}})],dirname(file)))
  const { id:revision, code, label, ...projection } = result.output?.change ?? {}
  if (result.outcome !== "committed" || result.actionId !== id || result.objectType !== namespace + "." + object ||
    result.objectId !== key || result.idempotencyKey !== key || revision !== key ||
    typeof code !== "string" || !code || typeof label !== "string" || !label ||
    !isDeepStrictEqual(projection, facts) ||
    !/^sha256:[a-f0-9]{64}$/.test(result.receipt?.receiptHash)) throw Error("Invalid screen decision")
  return { facts:projection as T, receipt:String(result.receipt.receiptHash), policy:policy.receipt, laws:policy.laws }
}

export function admitDefinition<T>(dir:string, file:string, namespace:string, action:string, object:string, facts:T) {
  const policy = load(dir,file,{actionId:namespace+"."+action,objectType:namespace+"."+object})
  if (!policy.laws?.total || policy.laws.byEnforcement?.enforced !== policy.laws.total)
    throw Error("Missing UI law enforcement")
  return perform(policy,namespace,action,object,facts)
}

export function admission(dir: string) {
  const {receipt,laws,assurance} = load(dir,"pack")
  const build = sourceTree(dir) ? {receipt,limits:uiLimits(process.env)}
    : JSON.parse(readFileSync(join(dir,"ui-build.json"),"utf8"))
  if (build.receipt !== receipt) throw Error("Preview pack changed since generation")
  const limits = validateLimits(build.limits)
  const policy = load(dir, "screen-change",{actionId:"studio.admit",objectType:"studio.ScreenChange"})
  const orders = load(dir, "purchasing")
  const treasury = load(dir, "drawer")
  checkBindings([...orders.artifacts,...treasury.artifacts],true)
  const definitions = {policy:policy.receipt, orders:orders.receipt, treasury:treasury.receipt}
  const bindings = hash(definitions)
  function check(plan: Plan, transition: Transition = {base:0,parent:0,revision:1,mode:"apply"}) {
    const rendered = present([{...plan,revision:transition.revision}], limits)[0]!
    const blocks = plan.blocks.flatMap(b => b.kind === "columns" ? b.children : [b])
    const count = (kind:string) => blocks.filter(b => b.kind === kind).length
    const width = Math.max(0,...rendered.bands.map(b => b.blocks.reduce((n,block) => n + block.tiles.length,0)))
    const displayed = rendered.bands.flatMap(band => band.blocks)
    const keys = blocks.flatMap(block => block.kind === "row" ? block.keys : [])
    const tiles = displayed.flatMap(block => block.tiles.map(tile => tile.id))
    if (!isDeepStrictEqual(keys, tiles)) throw Error("Metric bindings changed during layout")
    const facts = { ...fields(plan), content:hash(plan), bindings, ...transition,
      bands:plan.blocks.length, width, card_limit:limits.cards,
      tables:displayed.filter(block => block.kind === "orders").length,
      metrics:keys.length, tiles:tiles.length, drawer_position:blocks.findIndex(block => block.kind === "drawer")+1,
      collections:count("orders"), charts:count("chart"), drawers:count("drawer"), reviews:count("review") }
    const result = perform(policy,"studio","admit","ScreenChange",facts)
    const projection = project(result.facts)
    if (!isDeepStrictEqual(projection,plan)) throw Error("Screen projection changed during admission")
    return { facts:result.facts, definitions, receipt:result.receipt, projection }
  }
  return {check, bindings, limits, laws:policy.laws, pack:{receipt,laws},
    assurance:{pack:assurance, screens:policy.assurance, orders:orders.assurance, treasury:treasury.assurance}}
}
