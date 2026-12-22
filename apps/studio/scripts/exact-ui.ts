import { benchmark, sampleWindow } from "./exact-benchmark.ts"
import { previewOrigin } from "./preview-origin.ts"
import { admitSegments } from "./control-admission.ts"
import { admitInterface } from "./interface-admission.ts"
import { admission, hash } from "./screen-admission.ts"
import { adapters } from "../exact/operations.ts"
import { admitWorkPage } from "./work-admission.ts"
import { draftStep, historyLimit, lastRevision, revisionStep, screenLimit } from "./screen-state.ts"
import { exploreScreens } from "./explore-screens.ts"
import { checkScreenChanges } from "./check-screen-changes.ts"
import { openScreen, overview } from "./open-screen.ts"
import { previewCell, provisionOrders, purchasingCell } from "./preview-cell.ts"
import { recordCards } from "../worker/record-cards.ts"
import { Database } from "bun:sqlite"
import { LoroDoc } from "loro-crdt/base64"
import { readFileSync, readdirSync, realpathSync, statSync, watch } from "node:fs"
import { resolve, basename, dirname, join } from "node:path"
import ts from "typescript"
import { Norn } from "@norn/authoring/v2"
import { UI } from "../exact/screens.ts"
import { pageSource, memberCall, pageInput, unwrapped } from "./page-source.ts"
import { screen, row, note, review, orders, chart, heading, columns, cashDesk } from "../exact/screens.ts"

function loadSource(file: string) {
  if (statSync(file).size > 16384) throw Error("Screen source exceeds 16 KiB")
  return readFileSync(file, "utf8")
}
const definitions = basename(process.argv[1] ?? "") === "ui.js" ? join(dirname(resolve(process.argv[1]!)), "definitions") : join(import.meta.dir, "../exact")
let rules: ReturnType<typeof admission> | undefined
function policy() {
  return rules ??= admission(definitions)
}

export function previewRoute(path: string) {
  return path === "/" || path === "/studio" || /^\/orders\/ORD-[0-9]{1,12}$/.test(path) ||
    /^\/dashboards\/[a-z][a-z0-9-]{0,39}$/.test(path) ||
    /^\/(?:operations|studio)\/[A-Za-z0-9-]+(?:%20[A-Za-z0-9-]+)*$/.test(path) && path.length <= 120
}

export function composeSource(title:string, open:boolean, includeChart:boolean) {
  const id = "board-" + new Bun.CryptoHasher("sha256").update(title).digest("hex").slice(0,16)
  return pageSource(id,title,"indigo",[
    open ? 'UI.metrics("due", "unpaid")' : 'UI.metrics("total", "received", "due")',
    ...(includeChart ? ["UI.chart()"] : []),
    open ? 'UI.orders("open")' : 'UI.orders("all")', "UI.review()",
  ])
}

function legacyCalls(source:ts.SourceFile) {
  const [imp, exp] = source.statements
  if (source.statements.length !== 2 || !imp || !ts.isImportDeclaration(imp) ||
      !ts.isStringLiteral(imp.moduleSpecifier) || imp.moduleSpecifier.text !== "./screens.ts" ||
      imp.importClause?.name || imp.importClause?.isTypeOnly || imp.attributes ||
      !exp || !ts.isExportAssignment(exp) || exp.isExportEquals) throw Error("Expected a screens.ts import and default export")
  const named = imp.importClause?.namedBindings
  if (!named || !ts.isNamedImports(named)) throw Error("Expected named imports")
  const names = new Set<string>()
  for (const n of named.elements) {
    const key = n.name.text
    if (n.propertyName || n.isTypeOnly || names.has(key) || !["screen","row","note","review","orders","chart","heading","columns","cashDesk","override","custom"].includes(key)) throw Error("Invalid import")
    names.add(key)
  }
  function call(x: ts.Expression) {
    if (!ts.isCallExpression(x) || !ts.isIdentifier(x.expression) || !names.has(x.expression.text) ||
        x.questionDotToken || x.typeArguments) throw Error("Only imported screen builders are allowed")
    return { name: x.expression.text, args: [...x.arguments] }
  }
  const root = call(exp.expression)
  if (root.name !== "screen") throw Error("Expected screen()")
  function declared(x: ts.Expression, wanted: "override" | "custom") {
    const {value,kind} = unwrapped(x)
    if (kind && (kind !== wanted || !names.has(kind))) throw Error("Declare a page color with override and a hand-written block with custom")
    return value
  }
  return {call,args:root.args.map((x,at) => at < 2 ? x : declared(x,at === 2 ? "override" : "custom"))}
}

export function compileSource(code: string, pageOnly = false) {
  if (Buffer.byteLength(code) > 16384) throw Error("Screen source exceeds 16 KiB")
  if (!pageOnly && /^\s*root\s*=/.test(code)) return openScreen(code)
  if (ts.transpileModule(code, { reportDiagnostics: true }).diagnostics?.length) throw Error("Invalid TypeScript")
  const source = ts.createSourceFile("screen.ts", code, ts.ScriptTarget.Latest)
  const first = source.statements[0]
  const clause = first && ts.isImportDeclaration(first) ? first.importClause?.namedBindings : undefined
  const legacy = !pageOnly && clause && ts.isNamedImports(clause) && clause.elements.some(item => item.name.text === "screen")
    ? legacyCalls(source) : null
  const call = legacy?.call ?? ((x:ts.Expression) => {
    const {name,args} = memberCall(x,"UI")
    if (!Object.hasOwn(UI,name)) throw Error("Unregistered page component")
    return {name:name === "metrics" ? "row" : name,args}
  })
  function literal(x?: ts.Expression) {
    if (!x || !ts.isStringLiteral(x)) throw Error("Expected a string literal")
    return x.text
  }
  const [id,title,accent,...blocks] = legacy?.args ?? pageInput(source)
  function block(x: ts.Expression) {
    const { name, args } = call(x)
    if (name === "row") return row(...args.map(literal) as Parameters<typeof row>)
    if (name === "heading" && args.length === 1) return heading(literal(args[0]))
    if (name === "note" && args.length === 1) return note(literal(args[0]))
    if (name === "orders" && args.length === 1) return orders(literal(args[0]) as Parameters<typeof orders>[0])
    if (name === "cashDesk" && !args.length) return cashDesk()
    if (name === "chart" && !args.length) return chart()
    if (name === "review" && !args.length) return review()
    throw Error("Unsupported screen block")
  }
  const view = blocks.map(x => {
    const { name, args } = call(x)
    if (name !== "columns") return block(x)
    if (args.length !== 2) throw Error("Expected two columns")
    return columns(block(args[0]!), block(args[1]!))
  })
  const spec = {id:literal(id),title:literal(title),accent:literal(accent) as Parameters<typeof screen>[2],view}
  const order:Pick<typeof import("../exact/purchasing.norn.ts").Order,"kind"|"objectType"> =
    {kind:"object",objectType:"purchasing.Order"}
  const page = legacy ? spec : Norn.page({...spec,source:order})
  return screen(page.id,page.title,page.accent,...page.view)
}

const digestOnlyPolicies = new Set([
  "16ebef95c0d65cd404d29ad195aa6789c1803f4ec2314e498460322e06505d9b",
  "a87795f09533986b5c0a7c46308fa498fab8812964edf969598d5c9a0d463be3",
])

export function catalog(path: string, currentPolicy: typeof policy = policy) {
  const db = new Database(path, { create: true })
  db.exec(`PRAGMA busy_timeout=3000;
    CREATE TABLE IF NOT EXISTS screens(id TEXT PRIMARY KEY, rev INTEGER NOT NULL, body TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS screen_reservation(id TEXT PRIMARY KEY, ticket TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS screen_recovery(id TEXT PRIMARY KEY, floor INTEGER NOT NULL);
    CREATE TABLE IF NOT EXISTS screen_source(id TEXT, rev INTEGER, snapshot BLOB NOT NULL, PRIMARY KEY(id,rev));
    CREATE TABLE IF NOT EXISTS screen_decision(id TEXT PRIMARY KEY, rev INTEGER NOT NULL, decision TEXT NOT NULL)`)
  type Stored = {id:string; rev:number; body:string; decision:string|null; recordedRev:number|null}
  const entries = db.query<Stored, []>(`SELECT s.id,s.rev,s.body,d.decision,d.rev AS recordedRev FROM screens s
    LEFT JOIN screen_decision d ON d.id=s.id ORDER BY s.rowid LIMIT ${screenLimit+1}`)
  const known = new Map<string,{key:string; projection:string}>()
  let lastPolicy: ReturnType<typeof admission> | undefined
  function validate({id,rev,body,decision,recordedRev}:Stored, recheck = false) {
    const active = currentPolicy()
    if (active !== lastPolicy) {
      known.clear()
      lastPolicy = active
    }
    if (recordedRev !== null && recordedRev !== rev) throw Error("Screen decision revision mismatch")
    const snapshot = read.get(id,rev)
    if (!snapshot || !Number.isSafeInteger(rev) || rev < 1 || rev > lastRevision) throw Error("Missing screen revision")
    const key = hash([id,rev,body,decision,new Bun.CryptoHasher("sha256").update(snapshot.snapshot).digest("hex")])
    const cached = known.get(id)
    if (recheck || cached?.key !== key) {
      const plan = compileSource(version(id,rev).getText("source").toString())
      if (plan.id !== id || JSON.stringify(plan) !== body) throw Error("Screen source and projection disagree")
      const prior = decision === null ? undefined : JSON.parse(decision)
      if (decision !== null && (!prior?.facts || !prior.definitions)) throw Error("Invalid screen decision")
      const base = prior ? prior.facts.base : rev - 1
      const mode = prior ? prior.facts.mode : "apply"
      const audit = active.check(plan, {base,parent:rev-1,revision:rev,mode})
      const policyChanged = !!prior && prior.definitions.policy !== audit.definitions.policy
      if (prior && (hash(prior.definitions) !== prior.facts.bindings ||
        !/^[a-f0-9]{64}$/.test(prior.definitions.policy) ||
        hash({...prior.definitions, policy:audit.definitions.policy}) !== audit.facts.bindings ||
        (policyChanged && (!digestOnlyPolicies.has(prior.definitions.policy) || Object.hasOwn(prior.facts,"layout"))) ||
        (!policyChanged && (prior.facts.title !== audit.facts.title || prior.facts.accent !== audit.facts.accent ||
          hash(prior.facts.layout ?? null) !== hash(audit.facts.layout))) ||
        prior.facts.revision !== rev || prior.facts.screen !== id || prior.facts.parent !== rev - 1 ||
        prior.facts.content !== audit.facts.content || !/^sha256:[a-f0-9]{64}$/.test(prior.receipt)))
        throw Error("Screen admission changed")
      known.set(id,{key,projection:JSON.stringify(audit.projection)})
      if (recheck) return { id, revision:rev, admission:audit, recorded:!!prior, policyChanged }
      return {...audit.projection,revision:rev}
    }
    return {...JSON.parse(cached.projection),revision:rev}
  }
  function stored() {
    const rows = entries.all()
    if (rows.length > screenLimit) throw Error("Screen limit reached")
    return rows
  }
  function report() {
    return stored().map(row => {
      try { return validate(row) }
      catch { return {id:row.id,revision:row.rev,unavailable:true} }
    })
  }
  const list = () => report().filter(row => !row.unavailable)
  const ids = () => stored().map(row => row.id)
  const reservations = db.query<{id:string}, []>("SELECT id FROM screen_reservation")
  function occupied(saved:string[], pending:{id:string}[]) {
    return new Set([...saved,...pending.map(item => item.id)]).size
  }
  const reserve = db.transaction((id:string,ticket:string,base = 0) => {
    const saved = stored()
    const prior = saved.find(row => row.id === id)
    if ((prior?.rev ?? 0) !== base || (!prior && occupied(saved.map(row => row.id),reservations.all()) >= screenLimit))
      throw Error("Page conflict")
    if (prior) validate(prior)
    db.run("INSERT INTO screen_reservation VALUES(?,?)",[id,ticket])
  })
  const reset = () => { db.run("DELETE FROM screen_reservation") }
  const read = db.query<{snapshot: Uint8Array}, [string,number]>("SELECT snapshot FROM screen_source WHERE id=? AND rev=?")
  function version(id: string, rev: number) {
    const doc = new LoroDoc()
    const old = read.get(id, rev)
    if (old) doc.import(old.snapshot)
    return doc
  }
  const apply = db.transaction((source: string, expected: number, merge = false, recover = false) => {
    let s = compileSource(source)
    const screens = stored()
    const pending = reservations.all()
    if (pending.some(r => r.id === s.id)) throw Error("Page reserved for preview")
    const row = screens.find(page => page.id === s.id)
    const current = row?.rev ?? 0
    if (recover) {
      if (!row || current !== expected || merge || current < 1) throw Error("Recovery requires the current revision")
      let unavailable = false
      try { validate(row,true) } catch { unavailable = true }
      if (!unavailable) throw Error("Screen is already available")
    } else if (row) validate(row)
    const floor = db.query<{floor:number},[string]>("SELECT floor FROM screen_recovery WHERE id=?").get(s.id)?.floor ?? 1
    const available = expected === current || (Number.isSafeInteger(expected) && expected >= floor && !!read.get(s.id, expected))
    const decide = (same:boolean) => revisionStep(current,expected,merge,available,occupied(screens.map(row => row.id),pending),same)
    switch (decide(false)) {
      case "invalid": throw Error("Invalid expected revision")
      case "conflict": throw Error("Revision conflict. Current revision is " + current)
      case "full": throw Error("Screen limit reached")
    }
    const doc = recover ? new LoroDoc() : version(s.id, expected)
    const priorSource = current === expected ? doc.getText("source").toString() : version(s.id,current).getText("source").toString()
    doc.getText("source").update(source)
    doc.commit()
    if (current !== expected) {
      const latest = read.get(s.id, current)
      if (!latest) throw Error("No common source history")
      doc.import(latest.snapshot)
      const merged = compileSource(doc.getText("source").toString())
      if (merged.id !== s.id) throw Error("Merged screen identity changed")
      s = merged
    }
    const same = !recover && row?.body === JSON.stringify(s) && priorSource === doc.getText("source").toString()
    const step = decide(same)
    if (step === "retry") return { id:s.id, revision:current }
    if (step !== "write") throw Error("Revision limit reached")
    const rev = current + 1
    const {projection,...decision} = currentPolicy().check(s, {base:expected,parent:current,revision:rev,mode:merge ? "merge" : "apply"})
    if (recover) db.run("INSERT OR REPLACE INTO screen_recovery VALUES(?,?)",[s.id,rev])
    db.run("INSERT INTO screens VALUES(?,?,?) ON CONFLICT(id) DO UPDATE SET rev=excluded.rev, body=excluded.body", [s.id, rev, JSON.stringify(projection)])
    db.run("INSERT OR REPLACE INTO screen_decision VALUES(?,?,?)", [s.id, rev, JSON.stringify(decision)])
    db.run("INSERT INTO screen_source VALUES(?,?,?)", [s.id, rev, doc.export({ mode: "snapshot" })])
    db.run("DELETE FROM screen_source WHERE id=? AND rev<=?", [s.id, rev - historyLimit])
    return { id: s.id, revision: rev }
  })
  function source(id: string) {
    const current = stored().find(row => row.id === id)
    if (!current) throw Error("Source unavailable")
    validate(current)
    return version(id,current.rev).getText("source").toString()
  }
  const finish = db.transaction((id:string,ticket:string,code?:string,base = 0) => {
    const removed = db.run("DELETE FROM screen_reservation WHERE id=? AND ticket=?",[id,ticket])
    if (removed.changes !== 1) throw Error("Page changed")
    if (code !== undefined) {
      if (compileSource(code).id !== id) throw Error("Page changed")
      apply(code,base)
    }
  })
  return { list, ids, report, source, reserve:reserve.immediate, finish:finish.immediate, reset,
    apply:(code:string,expected:number,merge = false) => apply.immediate(code,expected,merge),
    recover:(code:string,expected:number) => apply.immediate(code,expected,false,true),
    verify:() => stored().map(row => validate(row,true)), close:() => db.close() }
}

export function changes(path: string, list: () => unknown, updates: EventTarget) {
  let stop: () => void
  return new ReadableStream<Uint8Array>({
    start(controller) {
      let last = ""
      const emit = () => {
        let next: string
        try { next = JSON.stringify(list()) }
        catch {
          stop()
          controller.error(Error("Screen catalog unavailable"))
          return
        }
        if (next === last) return
        last = next
        controller.enqueue(new TextEncoder().encode("data: " + next + "\n\n"))
      }
      const watcher = onSave(path, emit)
      updates.addEventListener("change", emit)
      stop = () => { updates.removeEventListener("change",emit); watcher.close() }
      emit()
    },
    cancel() { stop() },
  })
}

function onSave(file: string, run: () => void) {
  let timer: ReturnType<typeof setTimeout>
  const watcher = watch(dirname(file), (_, name) => {
    if (name && name !== basename(file)) return
    clearTimeout(timer)
    timer = setTimeout(() => {
      try { run() } catch (error) { console.error(String(error)) }
    }, 40)
  })
  watcher.on("close", () => clearTimeout(timer))
  return watcher
}

function follow(file: string, path: string, expected: number) {
  const db = catalog(path)
  const id = compileSource(loadSource(file)).id
  const publish = () => {
    const source = loadSource(file)
    const next = compileSource(source)
    if (next.id !== id) throw Error("Changed screen ID. Start a new follow for that screen")
    const saved = db.apply(source, expected)
    expected = saved.revision
    console.log(JSON.stringify(saved))
  }
  const watcher = onSave(file, publish)
  try { publish() } catch (error) { watcher.close(); throw error }
}

const client = `
addEventListener("load", () => {
  const channel = new EventSource("/__norn/live")
  channel.onmessage = event => {
    const { build, frame, error } = JSON.parse(event.data)
    if (build !== document.querySelector("script[data-norn-build]").dataset.nornBuild) {
      channel.close()
      location.reload()
      return
    }
    if (error) console.warn("Studio:", error)
    if (frame && globalThis.exact?.design?.(frame)?.live !== "applied")
      console.error("Studio: Exact rejected the design update")
  }
}, {once:true})
`

type Design = { shape: string; digest: string; tokens: unknown[] }
async function livePreview(dir: string, source: string, invalidate: () => void) {
  const current = join(dir, "current")
  const theme = join(source, "app.forma")
  const listeners = new Set<(data: string) => void>()
  const load = async () => {
    const build = readFileSync(current, "utf8").trim()
    if (!/^build\.[a-zA-Z0-9]+$/.test(build)) throw Error("Invalid preview build")
    const folder = join(dir, build)
    const root = realpathSync(join(folder, "dist")) + "/"
    const base: Design = JSON.parse(readFileSync(root + ".gen/dev-design.json", "utf8"))
    const { sameShape } = await import(join(folder, "dev-inline.mjs"))
    return { build, root, folder, base, sameShape, rules:admission(join(folder,"definitions")) }
  }
  let active = await load()
  let design = active.base
  let error = ""
  const message = () => "data: " + JSON.stringify({
    build: active.build, error,
    frame: { kind: "forma-snapshot", structure: design.shape, base: null, design: design.digest, tokens: design.tokens },
  }) + "\n\n"
  function broadcast() {
    const data = message()
    for (const send of listeners) send(data)
  }
  let revision = 0
  async function update() {
    const request = ++revision
    const { folder, base, sameShape } = active
    try {
      const candidate = readFileSync(theme, "utf8")
      admitSegments(join(folder,"definitions"),candidate)
      const result = Bun.spawn([join(folder, "reader"), "design", join(folder, "source/app.contract"), "-"], {
        env: { ...process.env, EXACT_ROOT: folder },
        stdin: new TextEncoder().encode(candidate), stdout: "pipe", stderr: "pipe",
      })
      const [code, output, diagnostics] = await Promise.all([
        result.exited, new Response(result.stdout).text(), new Response(result.stderr).text(),
      ])
      if (request !== revision) return
      if (code) throw Error(diagnostics.trim() || "Invalid theme")
      const next: Design = JSON.parse(output)
      if (!sameShape(base, next)) throw Error("Design structure changed. Run ui:pack or use Exact dev")
      design = next
      error = ""
    } catch (cause) {
      if (request !== revision) return
      console.error(String(cause))
      error = "Theme update refused. Showing the last valid theme. See the preview log."
    }
    broadcast()
  }
  onSave(theme, () => void update())
  onSave(current, () => {
    void load().then(next => {
      if (readFileSync(current, "utf8").trim() !== next.build) return
      if (next.build === active.build) return
      active = next
      design = next.base
      invalidate()
      return update()
    }).catch(console.error)
  })
  await update()
  return {
    get policy() { return active.rules },
    get root() { return active.root },
    get build() { return active.build },
    stream() {
      const encode = new TextEncoder()
      let send: (data: string) => void
      return new ReadableStream<Uint8Array>({
        start(controller) {
          send = data => controller.enqueue(encode.encode(data))
          listeners.add(send)
          send(message())
        },
        cancel() { listeners.delete(send) },
      })
    },
  }
}

export function pageReview(db:ReturnType<typeof catalog>, activePolicy:typeof policy, updates:EventTarget) {
  type Draft = {id:string; code:string; ticket:string; base:number; plan:ReturnType<typeof compileSource>}
  let drafts: Draft[] = []
  function savedIds(replacing?:string) {
    return db.ids().filter(id => id !== replacing && !drafts.some(d => d.id === id))
  }
  function list() {
    const pages = new Map(db.list().map(row => [row.id,row]))
    for (const draft of drafts)
      pages.set(draft.id,{...draft.plan,revision:draft.base+1,ticket:draft.ticket})
    return [...pages.values()]
  }
  function preview(code:string, expected?:number) {
    const base = expected === undefined ? 0 : expected
    if (!Number.isSafeInteger(base) || base < 0 || base >= lastRevision) throw Error("Invalid revision")
    const input = compileSource(code,expected !== undefined)
    if (base > 0 && db.source(input.id) === code) throw Error("Page is unchanged")
    const revision = base + 1
    const {projection:plan} = activePolicy().check(input,{base,parent:base,revision,mode:"apply"})
    const draft = {id:plan.id,code,plan,base,ticket:crypto.randomUUID()}
    const next = draftStep(savedIds(base ? draft.id : undefined),drafts,{kind:"preview",draft})
    if (!next.accepted) throw Error("Page conflict")
    db.reserve(draft.id,draft.ticket,base)
    drafts = next.drafts
    updates.dispatchEvent(new Event("change"))
    return {id:plan.id,title:plan.title,revision}
  }
  function decide(id:string,ticket:string,save:boolean) {
    const next = draftStep(savedIds(),drafts,{kind:save ? "save" : "dismiss",id,ticket})
    if (!next.accepted) throw Error("Page changed")
    db.finish(id,ticket,next.save?.code,next.save?.base)
    drafts = next.drafts
    updates.dispatchEvent(new Event("change"))
    return {status:save ? "saved" : "dismissed"}
  }
  function reset() {
    db.reset()
    drafts = []
    updates.dispatchEvent(new Event("change"))
  }
  return {list,preview,decide,reset}
}

async function serve(dir: string, path: string, source?: string) {
  const root = realpathSync(dir) + "/"
  const updates = new EventTarget()
  const live = source ? await livePreview(root, resolve(source), () => reviewQueue.reset()) : null
  const activePolicy = () => live?.policy ?? policy()
  const publicDir = live?.root ?? root
  if (resolve(path).startsWith(publicDir)) throw Error("Keep the database outside the web root")
  const db = catalog(path,activePolicy)
  if (realpathSync(path).startsWith(publicDir)) throw Error("Database inside web root")
  const { host, port } = new URL(previewOrigin())
  const reviewQueue = pageReview(db,activePolicy,updates)
  const {list,preview} = reviewQueue
  const local = previewCell(dir)
  const proofHome = process.env.EXACT_PROOF_CELL_HOME
  const purchasing = purchasingCell(proofHome ?? dir)
  const server = Bun.serve({
    hostname: "127.0.0.1", port: Number(port),
    async fetch(req, server) {
      const url = new URL(req.url)
      const origin = req.headers.get("origin")
      if ((live || proofHome) && url.pathname === "/__norn/purchasing") {
        if (req.method === "GET") server.timeout(req, 0)
        return purchasing(req)
      }
      const drawer = "/__norn/v2/actions/treasury.open_drawer"
      if (live && req.headers.get("host") === host && url.pathname.startsWith(drawer))
        return local(req, url.pathname.slice(drawer.length))
      if (live && req.headers.get("host") === host && req.method === "POST" && origin === "http://" + host &&
          url.pathname === "/__norn/page" && req.headers.get("content-type") === "application/json" &&
          Number(req.headers.get("content-length") ?? Infinity) <= 24576) {
        try {
          const input = await req.json()
          if (typeof input.source === "string" && Object.keys(input).length === 1)
            return Response.json(preview(input.source))
          if (typeof input.source === "string" && Object.keys(input).sort().join() === "revision,source")
            return Response.json(preview(input.source,input.revision))
          if (typeof input.save !== "boolean" || Object.keys(input).sort().join() !== "id,save,ticket")
            throw Error("Page changed")
          return Response.json(reviewQueue.decide(input.id,input.ticket,input.save))
        } catch { return new Response(null,{status:409}) }
      }
      if (live && req.headers.get("host") === host && url.pathname === "/__norn/compose" &&
          req.method === "POST" && origin === "http://" + host && req.headers.get("content-type") === "application/json" &&
          Number(req.headers.get("content-length") ?? Infinity) <= 1024) {
        const input = await req.json().catch(() => null)
        if (!input || typeof input.title !== "string" || !input.title.trim() || input.title.length > 64 ||
            typeof input.open !== "boolean" || typeof input.chart !== "boolean") return new Response(null, { status: 400 })
        try {
          return Response.json(preview(composeSource(input.title.trim(),input.open,input.chart)))
        } catch { return new Response(null, { status: 409 }) }
      }
      const cards = url.pathname === "/api/agent/record-cards"
      const dev = live && (cards || url.pathname === "/__norn/screens" || url.pathname === "/__norn/window") && origin === "http://127.0.0.1:8766"
      if (req.headers.get("host") !== host || req.method !== "GET" ||
          (origin !== null && origin !== "http://" + host && !dev)) return new Response(null, { status: 403 })
      const headers = { "Cache-Control": "no-store", "Cross-Origin-Resource-Policy": "same-origin", "X-Frame-Options": "DENY" }
      if (url.pathname === "/__norn/window") {
        server.timeout(req, 0)
        return sampleWindow(req, { ...headers, ...(dev ? { "Access-Control-Allow-Origin": origin, "Cross-Origin-Resource-Policy": "same-site", Vary: "Origin" } : {}) })
      }
      if (cards) {
        const response = recordCards(url.searchParams.get("view") ?? "")
        if (dev) {
          response.headers.set("Access-Control-Allow-Origin", origin)
          response.headers.set("Cross-Origin-Resource-Policy", "same-site")
          response.headers.set("Vary", "Origin")
        }
        return response
      }
      if (url.pathname === "/__norn/screens" && url.searchParams.has("stream")) {
        server.timeout(req, 0)
        return new Response(changes(path, list, updates), { headers: {
          ...headers, "Content-Type": "text/event-stream",
          ...(dev ? { "Access-Control-Allow-Origin": origin, "Cross-Origin-Resource-Policy": "same-site", Vary: "Origin" } : {}),
        } })
      }
      if (dev) return Response.json(list(), { headers: {
        ...headers, "Access-Control-Allow-Origin": origin, "Cross-Origin-Resource-Policy": "same-site", Vary: "Origin",
      } })
      if (url.pathname === "/__norn/screens") return Response.json(list(), { headers })
      if (live && url.pathname === "/__norn/live") {
        server.timeout(req, 0)
        return new Response(live.stream(), { headers: { ...headers, "Content-Type": "text/event-stream" } })
      }
      const directory = live?.root ?? root
      const generation = live?.build
      const route = previewRoute(url.pathname)
      const name = route ? "index.html" : url.pathname.slice(1)
      if (/^(?:assets\/)?[A-Za-z0-9][A-Za-z0-9_.-]*$/.test(name)) {
        const file = Bun.file(directory + name)
        if (await file.exists() && realpathSync(directory + name) === directory + name) {
          if (generation && name === "index.html") {
            return new Response(await file.text() + benchmark(url) + `<script data-norn-build="${generation}">${client}</script>`, {
              headers: { ...headers, "Content-Type": "text/html; charset=utf-8" },
            })
          }
          return new Response(file, { headers })
        }
      }
      return new Response(null, { status: 404 })
    },
  })
  if (live) {
    db.reset()
    process.once("exit",db.reset)
  }
  console.log(server.url.href)
}

function verifyOverview() {
  return overview.map(({id,title,accent,blocks}) => policy().check(screen(id,title,accent,...blocks)))
}

function checkPage(file: string) {
  const code = loadSource(file)
  const adapter = adapters.find(a => basename(file) === a.id + ".screen.ts")
  return adapter ? admitWorkPage(definitions,adapter,code) : policy().check(compileSource(code))
}

function main([cmd, file, db, rev, ...extra]: string[]) {
  if (!extra.length && file) {
    if (cmd === "seed-orders" && !db) return provisionOrders(file)
    if (cmd === "preview" && !db) {
      const source = loadSource(file)
      policy().check(compileSource(source))
      const origin = previewOrigin()
      return fetch(origin + "/__norn/page", {method:"POST",redirect:"error",headers:{origin,"content-type":"application/json"},
        body: JSON.stringify({source})}).then(r => {
        if (!r.ok) throw Error("Preview rejected. Check the page ID and the open session.")
        return r.json()
      })
    }
    if (cmd === "check" && !db) {
      const {projection,...admission} = checkPage(file)
      return {...projection,admission,assurance:policy().assurance}
    }
    if (cmd === "verify" && !db) {
      const examples = readdirSync(definitions).filter(f => f.endsWith(".screen.ts")).sort()
        .map(f => checkPage(join(definitions,f)))
      const saved = catalog(file)
      try {
        return {pack:policy().pack, assurance:policy().assurance, interface:admitInterface(definitions,policy().limits).evidence, laws:policy().laws, lifecycle:exploreScreens(), native:checkScreenChanges(definitions), builtins:verifyOverview(), examples, saved:saved.verify()}
      } finally { saved.close() }
    }
    if (cmd === "source" && db && !rev) {
      process.stdout.write(catalog(db).source(file))
      return
    }
    if (cmd === "inspect" && !db) return catalog(file).report()
    if (cmd === "recover" && db && rev && /^[1-9][0-9]*$/.test(rev)) return catalog(db).recover(loadSource(file),Number(rev))
    if (cmd === "live" && db && rev) return serve(file, db, rev)
    if (cmd === "serve" && db && !rev) return serve(file, db)
    if ((cmd === "apply" || cmd === "merge" || cmd === "follow") && db && rev && /^(0|[1-9]\d*)$/.test(rev)) {
      if (cmd === "follow") return follow(resolve(file), db, Number(rev))
      return catalog(db).apply(loadSource(file), Number(rev), cmd === "merge")
    }
  }
  throw Error("Usage: exact-ui.ts check FILE | apply|merge|recover|follow FILE DB EXPECTED_REV | inspect DB | verify DB | serve DIST DB | live HOME DB SOURCE")
}

if (import.meta.main) try {
  const result = await main(process.argv.slice(2))
  if (result !== undefined) console.log(JSON.stringify(result))
} catch (e) {
  console.error(e instanceof Error ? e.message : "Preview failed")
  process.exitCode = 1
}
