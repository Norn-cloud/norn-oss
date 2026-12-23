import { join } from "node:path"
import { configureWebMCP } from "./webmcp-support.ts"
import { nativeCli } from "./native-cli.ts"
import { recordReads } from "../exact/objects.ts"
import { shellReads } from "../exact/dashboard.ts"
import { fileURLToPath } from "node:url"
import { readdirSync, renameSync, unlinkSync } from "node:fs"
import { createParser } from "@openuidev/lang-core"
import { chart, columns, heading, note, orders, review, row, screen } from "../exact/screens.ts"

const str = { type: "string" }
const list = { type: "array" }
const component = (properties = {}) => ({ type: "object", properties, additionalProperties: false })
const schema = { $defs: {
  Screen: component({ id: str, title: str, accent: str, blocks: { type:"array", items:{ $ref:"#/$defs/Block" } } }),
  Block: { oneOf:["Metrics","Chart","Table","Review","Heading","Note","Columns"].map(name => ({ $ref:"#/$defs/" + name })) },
  Metrics: component({ keys: list }), Chart: component(), Table: component({ source: str, filter: str }), Review: component(),
  Heading: component({ text: str }), Note: component({ text: str }),
  Columns: component({ left: { $ref:"#/$defs/Block" }, right: { $ref:"#/$defs/Block" } }),
} }

function tokens(code: string) {
  const match = code.match(/"(?:[^"\\]|\\.)*"|[a-zA-Z]+|[=(),[\]]|\s+|./gu) ?? []
  return JSON.stringify(match.filter(token => token.trim()))
}

export function openScreen(code: string) {
  if (code.length > 16384) throw Error("Oversized screen")
  const { root, meta } = createParser(schema, "Screen").parse(code)
  if (!root || root.typeName !== "Screen" || root.statementId !== "root" || root.partial ||
      root.hasDynamicProps || meta.incomplete || meta.errors.length || meta.statementCount !== 1 ||
      !Array.isArray(root.props.blocks)) throw Error("Expected a complete static OpenUI screen")
  const { id, title, accent, blocks } = root.props
  if (typeof id !== "string" || typeof title !== "string" || typeof accent !== "string")
    throw Error("Invalid screen metadata")
  type Element = { typeName:string; partial:boolean; hasDynamicProps:boolean; props:Record<string,unknown> }
  type Leaf = ReturnType<typeof heading>
  type Item<T> = { value:T; call:string }
  function blockCall(input: unknown, nested: true): Item<Leaf>
  function blockCall(input: unknown): Item<ReturnType<typeof columns>>
  function blockCall(input: unknown, nested = false): Item<ReturnType<typeof columns>> {
    const block = input as Element
    if (!block || block.partial || block.hasDynamicProps || !block.props) throw Error("Incomplete OpenUI block")
    switch (block.typeName) {
      case "Metrics":
        if (!Array.isArray(block.props.keys)) throw Error("Expected metric bindings")
        return { value:row(...block.props.keys), call:"Metrics(" + JSON.stringify(block.props.keys) + ")" }
      case "Table":
        if (block.props.source !== "orders") throw Error("Unknown collection")
        return { value:orders(block.props.filter as Parameters<typeof orders>[0]), call:'Table("orders",' + JSON.stringify(block.props.filter) + ")" }
      case "Chart": return { value:chart(), call:"Chart()" }
      case "Review": return { value:review(), call:"Review()" }
      case "Heading":
        if (typeof block.props.text !== "string") throw Error("Expected heading text")
        return { value:heading(block.props.text), call:"Heading(" + JSON.stringify(block.props.text) + ")" }
      case "Note":
        if (typeof block.props.text !== "string") throw Error("Expected note text")
        return { value:note(block.props.text), call:"Note(" + JSON.stringify(block.props.text) + ")" }
      case "Columns": {
        if (nested || !block.props.left || !block.props.right) throw Error("Columns require two leaf components")
        const left = blockCall(block.props.left, true), right = blockCall(block.props.right, true)
        return { value:columns(left.value, right.value), call:"Columns(" + left.call + "," + right.call + ")" }
      }
      default: throw Error("Unknown OpenUI component")
    }
  }
  const items = blocks.map((block: unknown) => blockCall(block))
  const calls = items.map(item => item.call)
  const canonical = "root=Screen(" + [id, title, accent].map(x => JSON.stringify(x)).join(",") + ",[" + calls.join(",") + "])"
  if (tokens(code) !== tokens(canonical)) throw Error("Only literal catalog calls are allowed")
  return screen(id, title, accent as Parameters<typeof screen>[2], ...items.map(item => item.value))
}

export const overview = [
  screen("summary","Summary","norn",row("total","received","due"),chart(),orders("all")),
  screen("balances","Balances","norn",row("due","unpaid"),chart(),orders("all")),
].map(plan => ({ ...plan, revision: 1 }))

if (import.meta.main && process.argv[2] === "--emit-overview") {
  if (!process.argv[3]) throw Error("Missing Exact build directory")
  const { admission } = await import("./screen-admission.ts")
  const api = Bun.spawnSync([nativeCli(), "openapi"], {timeout: 10000})
  if (!api.success) throw Error("Runtime API unavailable")
  const spec = JSON.parse(api.stdout.toString())
  const reads = recordReads(spec)
  const supported = shellReads(spec)
  const dir = join(import.meta.dir,"../exact")
  const { admitInterface } = await import("./interface-admission.ts")
  const policy = admission(dir)
  const ui = admitInterface(dir,policy.limits,process.env.EXACT_STUDIO_MODE === "pack")
  const admitted = overview.map(({revision,...plan}) => ({...policy.check(plan).projection,revision}))
  let maps: unknown[] = []
  let ontology: import("../exact/objects.ts").OntologyCatalog = { types: [] }
  let pages: unknown[] = []
  if (process.argv[4] === "--include-samples") {
    const adapter = await import("../exact/objects.ts")
    const fixtureRoot = new URL("../../../fixtures/demo/explorer/", import.meta.url)
    const sample = Bun.file(new URL("three-systems.definitions.json", fixtureRoot))
    const sampleDigest = new Bun.CryptoHasher("sha256").update(await sample.arrayBuffer()).digest("hex")
    const artifacts = await sample.json()
    if (!Array.isArray(artifacts)) throw Error("Invalid sample definitions")
    maps = adapter.projectMaps(artifacts)
    ontology = adapter.projectOntology(artifacts)

    const root = fileURLToPath(fixtureRoot)
    const samplePin = JSON.stringify({ org: "org_demo", env: "dev", user: "sample-reader", role: "member" })
    const files: string[] = []
    for await (const file of new Bun.Glob("objects/*.page.json").scan({ cwd: root })) files.push(file)
    const source = async (path: string) => {
      if (path === "/api/me") return Response.json({ user: { id: "sample-reader" },
        organization: { id: "org_demo", role: "member" }, environmentId: "dev" })
      if (path.startsWith("/api/host/v1/definitions?")) return Response.json({ admitted: true, version:1, receiptSha256:sampleDigest, artifacts })
      const request = new URL(path, "http://sample.invalid")
      const match = request.pathname.match(/^\/api\/host\/v1\/objects\/([^/]+)$/)
      if (!match) throw Error("Unexpected sample read")
      const type = decodeURIComponent(match[1]!)
      const after = request.searchParams.get("after") ?? ""
      const file = files.find(name => {
        if (after === "") return name === `objects/${type}.page.json`
        const page = name.match(/^objects\/(.+)\.after\.(.+)\.page\.json$/)
        return page?.[1] === type && page[2]!.replaceAll("~", "/") === after
      })
      if (!file) throw Error("Sample page unavailable")
      return new Response(await Bun.file(new URL(file, fixtureRoot)).text(), {
        headers: { "content-type": "application/json" },
      })
    }

    const types = ontology.types.map(item => item.id)
    for (const type of types.filter(type => files.includes(`objects/${type}.page.json`))) {
      let cursor = ""
      let page: Awaited<ReturnType<typeof adapter.installedObjects>> | undefined
      let detailOffset = 0
      let rows: Awaited<ReturnType<typeof adapter.installedObjects>>["rows"] = []
      let details: Awaited<ReturnType<typeof adapter.installedObjects>>["details"] = []
      let states = new Map<string, { id: string; count: number; share: number }>()
      for (let count = 0; count < 16; count++) {
        const next = await adapter.installedObjects(source, type, samplePin, cursor, "", ui.shell.recordSections)
        if (next.id !== type || next.pin !== samplePin) throw Error("Invalid sample page scope")
        page ??= next
        const first = rows.length
        rows.push(...next.rows.map((row, i) => ({ ...row, index:first + i, detailIndex: row.detailIndex + detailOffset })))
        details.push(...next.details)
        detailOffset = details.length
        for (const state of next.states) {
          const current = states.get(state.id)
          states.set(state.id, { id: state.id, count: (current?.count ?? 0) + state.count, share: 0 })
        }
        if (!next.next || next.next === cursor) break
        cursor = next.next
        if (count === 15) throw Error("Sample page limit exceeded")
      }
      if (!page) continue
      const total = rows.length
      const combinedStates = Array.from(states.values()).map(state => ({ ...state,
        share: Math.round(state.count * 100 / Math.max(1, total)) }))
      pages.push({ ...page, rows, details, states: combinedStates, types: [{ id: type }],
        pin: "", sample: true, next: "", after: "", previous: "", last: "", offset: 0, total })
    }
  }
  const output = process.argv[3]
  await Bun.write(output + "/.ui-build.json.tmp", JSON.stringify({receipt:policy.pack.receipt,limits:ui.shell.limits}))
  if (await Bun.file(join(output,"app.json")).exists()) configureWebMCP(output,ui.faces)
  else if (process.env.EXACT_STUDIO_MODE) throw Error("Missing Exact manifest")
  if (process.env.EXACT_STUDIO_MODE === "release") {
    const { emitMcp } = await import("./emit-mcp.ts")
    await emitMcp(join(output,"../studio-mcp.js"),ui.remote)
  }
  const contracts = Object.keys(ui.contracts)
  for (const file of contracts) await Bun.write(output + "/." + file + ".tmp",ui.contracts[file]!)
  await Bun.write(output + "/.overview.ts.tmp", "export const overview = " + JSON.stringify(admitted) + " as const" +
    "\nexport const shell = " + JSON.stringify(ui.shell) + " as const" +
    "\nexport const recordSupport = " + JSON.stringify(reads) + " as const" +
    "\nexport const shellSupport = " + JSON.stringify(supported) + " as const" +
    "\nexport const limits = shell.limits" +
    "\nexport const explorer: import(\"./ontology.ts\").ExplorerConfig = " + JSON.stringify(ui.explorer) +
    "\nexport const hostBindings: import(\"./bindings.ts\").HostBindingProjection = " + JSON.stringify(ui.bindings) +
    "\nexport const sampleMaps = " + JSON.stringify(maps) +
    "\nexport const sampleOntology = " + JSON.stringify(ontology) +
    "\nexport const samplePages = " + JSON.stringify(pages) + "\n")
  for (const file of ["overview.ts",...contracts,"ui-build.json"]) renameSync(join(output,"."+file+".tmp"),join(output,file))
  for (const file of readdirSync(output)) if (/^app-[a-z-]+\.contract$/.test(file) && !contracts.includes(file)) unlinkSync(join(output,file))
}
