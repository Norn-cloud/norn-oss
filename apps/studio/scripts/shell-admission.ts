import { uiLimits, type Limits } from "../exact/cardinality.ts"
import { admitDefinition } from "./screen-admission.ts"

const renderers = {
  summary:["purchasing","orderBook","dashboard"],
  orders:["purchasing","orderBook","list-detail"],
  flagged:["purchasing","orderBook","list-detail"],
  outstanding:["collections","orderBook","list-detail"],
  paid:["collections","orderBook","list-detail"],
  drafts:["dashboards","localScreens","dashboard"],
  saved:["dashboards","saved","dashboard"],
  views:["dashboards","installedViews","list-detail"],
  datasets:["lake","workspaceMaps","gallery"],
  objects:["ontology","ontology","list-detail"],
  graph:["ontology","ontology","graph"],
  mappings:["mapper","workspaceMaps","list-detail"],
  lineage:["mapper","workspaceMaps","timeline"],
  flows:["flows","automationCatalog","list-detail"],
  connectors:["connections","connectorCatalog","list-detail"],
} as const

type View = keyof typeof renderers
type Tone = "indigo" | "violet" | "sky" | "emerald" | "amber" | "rose"
function page(view:View, id:string, icon:string, tone:Tone, short = id, label = id) {
  const [,source,presentation] = renderers[view]
  return {view,id,label,short,icon,tone,source,presentation,
    audience:view === "drafts" ? "preview" : view === "saved" || view === "views" ? "session" : "both"}
}
function app(id:typeof renderers[View][0],label:string,icon:string,tone:Tone,
  summary:"none"|"purchases"|"balance"|"datasets"|"fields",...pages:ReturnType<typeof page>[]) {
  return {id,label,icon,tone,summary,pages}
}

export function shellDefinition(limits:Limits = uiLimits(process.env)) {
  return {
    ...limits,
    record_sections:["Overview","Lineage","History","Rules"] as const,
    spaces:[
      {id:"operations",title:"Operations",label:"Operations",short:"Ops",icon:"chart",tone:"indigo",apps:[
        app("purchasing","Purchasing","layers","indigo","purchases",
          page("summary","Overview","chart","indigo","Home"),page("orders","Orders","list","violet"),
          page("flagged","Flagged","bookmark","rose","Review")),
        app("collections","Collections","timer","amber","balance",
          page("outstanding","Outstanding","timer","amber","Due"),page("paid","Paid","checkmark","emerald")),
        app("dashboards","Dashboards","chart","violet","none",
          page("drafts","Dashboards","chart","sky"),page("saved","Saved","chart","sky"),
          page("views","Views","list","sky")),
      ]},
      {id:"studio",title:"Norn Studio",label:"Studio",short:"Studio",icon:"layers",tone:"violet",apps:[
        app("lake","Data lake","layers","indigo","datasets",page("datasets","Data lake","layers","indigo","Lake","Datasets")),
        app("ontology","Ontology","list","emerald","none",
          page("objects","Objects","layers","emerald"),page("graph","Knowledge graph","layers","violet")),
        app("mapper","Mapper","adjust","violet","fields",
          page("mappings","Mappings","adjust","violet","Map"),page("lineage","Lineage","activity","amber")),
        app("flows","Automations","activity","amber","none",page("flows","Automations","activity","amber")),
        app("connections","Connectors","link","emerald","none",page("connectors","Connectors","link","emerald")),
      ]},
    ],
  }
}

export function admitShell(dir:string,input=shellDefinition()) {
  const result = admitDefinition(dir,"shell","studio","configure_shell","Shell",input)
  const {spaces,record_sections,pills,cards,preview,graph} = result.facts
  const apps = new Set<string>(), ids = new Set<string>(), routes = new Map<View,string>()
  for (const space of spaces) {
    for (const pin of space.apps) {
      if (apps.has(pin.id)) throw Error("Duplicate applet")
      apps.add(pin.id)
      for (const destination of pin.pages) {
        const {id,view} = destination
        if (!/^[A-Za-z0-9-]+(?: [A-Za-z0-9-]+)*$/.test(id) || id.startsWith("dashboard-") || ids.has(id))
          throw Error("Invalid or duplicate page route")
        if (routes.has(view) || renderers[view][0] !== pin.id) throw Error("Invalid page owner or duplicate renderer")
        ids.add(id)
        routes.set(view,id)
      }
    }
  }
  if (routes.size !== Object.keys(renderers).length) throw Error("Missing page renderer")
  return {...result,projection:{spaces,recordSections:record_sections,limits:{pills,cards,preview,graph},
    routes:Object.fromEntries(routes) as Record<View,string>}}
}

export function renderRoutes(template:string, shell:ReturnType<typeof admitShell>["projection"]) {
  const used = new Set<string>()
  const labels = new Map(shell.spaces.map(space => [space.id,space]))
  const scoped = template.replace(/"@space\.([a-z]+)\.(icon|label)"/g,(_,id:string,key:string) => {
    const space = labels.get(id)
    if (!space || !space.label || /[\x00-\x1f]/.test(space.label)) throw Error("Invalid space label")
    return JSON.stringify(key === "icon" ? "symbol:" + space.icon : space.label)
  })
  if (scoped.includes("@space.")) throw Error("Invalid space slot")
  const rendered = scoped.replace(/"@route\.([a-z]+)"/g,(_,view:string) => {
    if (!Object.hasOwn(shell.routes,view)) throw Error("Unknown renderer "+view)
    used.add(view)
    return JSON.stringify(shell.routes[view as View])
  })
  for (const view of Object.keys(shell.routes)) if (!used.has(view)) throw Error("Unbound renderer "+view)
  if (rendered.includes("@route.")) throw Error("Invalid route slot")
  return rendered
}
