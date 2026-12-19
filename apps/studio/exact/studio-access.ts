import { choice, studioModule, type Applet, type ShellSpace } from "./navigation.ts"
import { workspace, type ShellReads } from "./dashboard.ts"
import { collection, installedObjects, projectMaps, projectOntology, scopedArtifacts } from "./objects.ts"

type Send = Parameters<typeof workspace>[0]
export type StudioReads = Readonly<Pick<ShellReads, "flows">>
const unsupportedReads: StudioReads = { flows: false }
const record = (value:unknown): value is Record<string,unknown> => !!value && typeof value === "object" && !Array.isArray(value)

function scopedCatalog(value: unknown, org: string, env: string) {
  if (!record(value) || value.admitted !== true ||
      !Number.isSafeInteger(value.version) || Number(value.version) < 1 ||
      typeof value.receiptSha256 !== "string" || !/^[a-f0-9]{64}$/.test(value.receiptSha256))
    throw Error("Invalid Studio catalog")
  return scopedArtifacts(value,org,env)
}

export async function studioRecords(send: Send, name: string, expected: string, after = "", focus = "",
  sections?: Parameters<typeof installedObjects>[5]) {
  const denied = Error("Record read denied")
  try {
    const page = await installedObjects(async (path, init) => {
      const response = await send(path,init)
      if (response.status === 403 && path.startsWith("/api/host/v1/objects/")) {
        await response.body?.cancel()
        throw denied
      }
      return response
    },name,expected,after,focus,sections)
    return {page, denied:false}
  } catch (error) {
    if (error !== denied) throw error
    await workspace(send,expected)
    return {page:collection(name,[],[],[],expected,""), denied:true}
  }
}

export async function installedStudio(
  send: Send,
  expected: string,
  requested: string,
  spaces: readonly ShellSpace[],
  reads: StudioReads = unsupportedReads,
) {
  if (!expected) throw Error("Missing Studio scope")
  const definition = spaces.find(space => space.id === "studio")
  if (!definition) throw Error("Missing Studio definition")
  const tools = definition.apps.flatMap((app):Applet[] => {
    const [first,...rest] = app.pages.filter(p => p.audience === "both" || p.audience === "session")
      .map(p => choice(p.label,p.icon,p.tone,p.short,p.id))
    return first ? [{id:app.id,label:app.label,icon:app.icon,tone:app.tone,pages:[first,...rest]}] : []
  })
  const scope = await workspace(send,expected)
  const {org,env} = scope.active
  const request = async (path:string) => {
    const response = await send(path,{method:"GET",credentials:"same-origin",cache:"no-store",redirect:"error",
      headers:{"x-norn-expected-org":org,"x-norn-expected-env":env}})
    if (response.status === 403 || response.status === 404) {
      await response.body?.cancel()
      return null
    }
    if (response.status !== 200 || !response.headers.get("content-type")?.includes("application/json"))
      throw Error("Studio unavailable")
    return await response.json() as unknown
  }
  const sources = new Set<string>()
  const [definitions,status] = await Promise.all([
    request("/api/host/v1/definitions?" + scope.query),
    request("/api/connectors/status").catch(() => null),
  ])
  const artifacts = definitions === null ? [] : scopedCatalog(definitions,org,env)
  if (definitions !== null) {
    sources.add("ontology")
    sources.add("workspaceMaps")
    if (reads.flows === true) {
      const flows = await request("/api/host/v1/definitions:list?kind=flow&limit=1&" + scope.query).catch(() => null)
      if (record(flows) && Array.isArray(flows.items) && flows.items.length === 1 && flows.items.every(item =>
          record(item) && item.kind === "flow" && typeof item.id === "string" && item.id !== "" &&
          (item.lifecycle === "active" || item.lifecycle === "retired") && Number.isSafeInteger(item.version) &&
          Number(item.version) > 0 && typeof item.canStart === "boolean"))
        sources.add("automationCatalog")
    }
  }
  if (record(status) && typeof status.gateway === "string" && status.gateway.startsWith("https://"))
    sources.add("connectorCatalog")
  await scope.confirm()
  const pages = new Map<string,string>()
  for (const app of definition.apps) for (const page of app.pages) {
    if ("source" in page && typeof page.source === "string" && sources.has(page.source)) pages.set(page.id,page.source)
  }
  const menu = studioModule(expected,{pin:scope.pin,pages:[...pages.keys()]},...tools)
  const home = menu.pages.find(p => pages.get(p.id) === "ontology")?.id ?? menu.home
  const destination = requested || home
  const source = menu.pages.some(p => p.id === destination) ? pages.get(destination) : undefined
  return {
    pin:scope.pin,home,pins:menu.pins,pages:menu.pages,
    spaces:menu.space ? [choice(definition.label,definition.icon,definition.tone,definition.short,definition.id)] : [],
    types:source === "ontology" ? projectOntology(artifacts).types : [],
    datasets:source === "workspaceMaps" ? projectMaps(artifacts) : [],
  }
}
