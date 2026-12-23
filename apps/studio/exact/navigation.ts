export const appMarks = ["access", "app", "approvals", "chat", "collections", "connections", "dashboards", "flows", "history", "inventory", "lake", "mapper", "ontology", "people", "plan", "purchasing", "releases", "requests", "rules", "shifts", "stores", "supply", "treasury", "work"] as const
export type AppMark = typeof appMarks[number]
export const markIcon = (mark: AppMark | undefined) => "app:" + (mark ?? "app")
export const shellIcon = (id: string) => markIcon(appMarks.find(name => name === id))
const iconRef = (icon: string) => icon.startsWith("app:") ? icon : "symbol:" + icon

export const choice = (label: string, icon: string, tone: string, short = label, id = label) =>
  ({ id, label, icon: iconRef(icon), tone, short, owner: "" })
export type View = ReturnType<typeof choice>
export type Applet = {
  id: string
  label: string
  icon: string
  tone: string
  pages: [View, ...View[]]
  preview?: { caption: string; values: number[] }
  badge?: string
  about?: { label: string; ids: readonly string[] }
}

export function navigation(...applets: Applet[]) {
  const ids = new Set<string>()
  const pageIds = new Set<string>()
  const pages: View[] = []
  const pins = applets.map(app => {
    if (ids.has(app.id)) throw Error("Duplicate applet")
    ids.add(app.id)
    const destinations = app.pages.map(page => {
      if (pageIds.has(page.id)) throw Error("Ambiguous page owner")
      pageIds.add(page.id)
      return { ...page, owner: app.id }
    })
    pages.push(...destinations)
    const values = app.preview?.values ?? []
    const maximum = Math.max(1, ...values)
    return { caption: app.preview?.caption ?? "", marks: values.map((value, i) => ({
      id: String(i), height: Math.round(34 * value / maximum),
    })), id: app.id, label: app.label, icon: iconRef(app.icon), tone: app.tone,
      home: app.pages[0].id, pages:destinations, pageIds:destinations.map(page => page.id), badge: app.badge ?? "",
      about: app.about?.label ?? "", aboutIds: destinations.map(page => page.id).filter(id => app.about?.ids.includes(id)) }
  })
  return { pins, pages }
}

export type StudioAccess = { pin: string; pages: readonly string[] }

export function studioModule(expected: string, access: StudioAccess | null, ...apps: Applet[]) {
  const valid = typeof expected === "string" && expected.trim() !== "" && access?.pin === expected &&
    Array.isArray(access.pages) && access.pages.every(id => typeof id === "string" && id.trim() !== "")
  const allowed = new Set(valid ? access.pages : [])
  const visible = apps.flatMap((app): Applet[] => {
    const [first, ...others] = app.pages.filter(page => allowed.has(page.id))
    if (!first) return []
    if (others.length + 1 === app.pages.length) return [app]
    return [{id:app.id, label:app.label, icon:app.icon, tone:app.tone, pages:[first,...others]}]
  })
  const menu = navigation(...visible)
  return {
    ...menu,
    space: menu.pages.length ? choice("Studio","layers","violet","Studio","studio") : null,
    home: menu.pages[0]?.id ?? "",
  }
}

export function sessionSources(active: {
  catalog:boolean; purchases?:boolean; saved?:boolean; automation?:boolean; connectors?:boolean
}) {
  const sources = new Set<string>()
  if (active.catalog) {
    sources.add("ontology")
    sources.add("workspaceMaps")
    sources.add("installedViews")
    if (active.purchases) sources.add("orderBook")
    if (active.automation) sources.add("automationCatalog")
  }
  if (active.saved) sources.add("saved")
  if (active.connectors) sources.add("connectorCatalog")
  return sources
}

export type ShellSpace = {
  id:string; title:string; label:string; short:string; icon:string; tone:string
  apps:readonly {
    id:string; label:string; icon:string; tone:string; summary:string
    pages:readonly {id:string; label:string; short:string; icon:string; tone:string; audience:string; source:string}[]
  }[]
}

export function workspaceNavigation(spaces:readonly ShellSpace[], id:string, preview:boolean,
  summaries:Record<string,Pick<Applet,"preview"|"badge">>) {
  const space = spaces.find(s => s.id === id)
  if (!space) throw Error("Unavailable space")
  const pins = space.apps.flatMap((app):Applet[] => {
    const [first,...rest] = app.pages.filter(p => p.audience === "both" || p.audience === (preview ? "preview" : "session"))
      .map(p => choice(p.label,p.icon,p.tone,p.short,p.id))
    return first ? [{id:app.id,label:app.label,icon:shellIcon(app.id),tone:app.tone,pages:[first,...rest],...summaries[app.summary]}] : []
  })
  return {id:space.id,title:space.title,spaces:spaces.map(s => choice(s.label,s.icon,s.tone,s.short,s.id)),...navigation(...pins)}
}
