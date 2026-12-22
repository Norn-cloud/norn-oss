import { join } from "node:path"
import { readdirSync, renameSync, unlinkSync } from "node:fs"
import { configureWebMCP } from "./webmcp-support.ts"
import { nativeCli } from "./native-cli.ts"
import { recordReads } from "../exact/objects.ts"
import { shellReads } from "../exact/dashboard.ts"
import { overview } from "./open-screen.ts"

export type OverviewOptions = { samples?: string; mode?: string }

export async function emitOverview(dir: string, output: string, options: OverviewOptions = {}) {
  const { admission } = await import("./screen-admission.ts")
  const api = Bun.spawnSync([nativeCli(), "openapi"], {timeout: 10000})
  if (!api.success) throw Error("Runtime API unavailable")
  const spec = JSON.parse(api.stdout.toString())
  const reads = recordReads(spec)
  const supported = shellReads(spec)
  const { admitInterface } = await import("./interface-admission.ts")
  const policy = admission(dir)
  const ui = admitInterface(dir,policy.limits,options.mode === "pack")
  const admitted = overview.map(({revision,...plan}) => ({...policy.check(plan).projection,revision}))
  let maps: unknown[] = []
  let ontology: import("../exact/objects.ts").OntologyCatalog = { types: [] }
  let pages: unknown[] = []
  if (options.samples) {
    const adapter = await import("../exact/objects.ts")
    const root = options.samples
    const sample = Bun.file(join(root, "three-systems.definitions.json"))
    const sampleDigest = new Bun.CryptoHasher("sha256").update(await sample.arrayBuffer()).digest("hex")
    const artifacts = await sample.json()
    if (!Array.isArray(artifacts)) throw Error("Invalid sample definitions")
    maps = adapter.projectMaps(artifacts)
    ontology = adapter.projectOntology(artifacts)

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
      return new Response(await Bun.file(join(root, file)).text(), {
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
  await Bun.write(output + "/.ui-build.json.tmp", JSON.stringify({receipt:policy.pack.receipt,limits:ui.shell.limits}))
  if (await Bun.file(join(output,"app.json")).exists()) configureWebMCP(output,ui.faces)
  else if (options.mode) throw Error("Missing Exact manifest")
  if (options.mode === "release") {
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
