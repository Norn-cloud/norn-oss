import { boardValueLimit } from "./studio-board.ts"
import { admitDefinition } from "./screen-admission.ts"
import type { HostBindingProjection } from "../exact/bindings.ts"

export function agentDefinition() {
  return { tools: [
    { name:"norn_pages", source:"catalog", effect:"read", input:"none", preview_only:false, remote:true,
      title:"List accessible pages", description:"List Studio page IDs and their owning applets in the current workspace." },
    { name:"norn_open_page", source:"catalog", effect:"navigate", input:"destination", preview_only:false, remote:false,
      title:"Open a page", description:"Navigate this tab to a listed page ID. Open Ontology to search types or read relationships." },
    { name:"norn_order_metrics", source:"orderBook", effect:"read", input:"none", preview_only:false, remote:true,
      title:"Read purchase order totals", description:"Read USD order value, received, outstanding and open count. Does not report profit." },
    { name:"norn_search_types", source:"ontology", effect:"read", input:"query", preview_only:false, remote:true,
      title:"Find object types", description:"Search visible object type IDs and labels. Returns up to 20 matches. Refine the query for more." },
    { name:"norn_type_detail", source:"ontology", effect:"read", input:"type", preview_only:false, remote:true,
      title:"Describe an object type", description:"Read a visible type’s field count and up to ten incoming and outgoing relationships per direction. No record values." },
    { name:"norn_dashboard", source:"localScreens", effect:"read", input:"destination", preview_only:true, remote:false,
      title:"Describe dashboard", description:"Describe the components and revision of a local dashboard by its listed ID." },
    { name:"norn_preview_page", source:"previewPage", effect:"propose", input:"proposal", preview_only:true, remote:false,
      title:"Preview a dashboard for review", description:"Stage a local dashboard for human review. Only registered UI.metrics (total, received, due, unpaid), chart, orders (open, flagged, all), review, heading, note and columns are supported. Open the returned page ID. Only a person can save it." },
    { name:"norn_board_read", source:"board", effect:"read", input:"thread", preview_only:false, remote:true,
      title:"Read a thread", description:"Read the first 100 messages in the selected room thread." },
    { name:"norn_board_claim", source:"board", effect:"claim", input:"thread", preview_only:false, remote:true,
      title:"Claim a task", description:"Claim the thread exclusively for five minutes." },
    { name:"norn_board_proposal", source:"board", effect:"propose", input:"decision", preview_only:false, remote:true,
      title:"Propose a change", description:"Record a proposal for human confirmation. No business change is applied." },
    { name:"norn_board_wait", source:"board", effect:"read", input:"cursor", preview_only:false, remote:true,
      title:"Wait for a reply", description:"Wait up to ten seconds for the next message after the supplied thread cursor." },
  ] } as const
}

export type AgentTool = ReturnType<typeof agentDefinition>["tools"][number]

const thread = {room:{title:"Room ID"},thread:{title:"Thread ID"}}
const inputs = {
  thread,
  cursor:{...thread,after:{title:"Last message ID"}},
  decision:{...thread,operation:{title:"Stable proposal ID"},text:{title:"Proposed change"}},
  none:{},
  destination:{destination:{title:"Page ID",description:"The exact destination ID returned by norn_pages, without a URL."}},
  query:{query:{title:"Search",description:"Part of a visible object type ID or label, up to 256 characters."}},
  type:{type:{title:"Type ID",description:"The exact type ID from norn_search_types."}},
  proposal:{
    source:{title:"Page declaration",description:'Complete TypeScript with these imports and a default export. Example: import { Norn } from "@norn/authoring/v2"; import { Order } from "./purchasing.norn.ts"; import { UI } from "./screens.ts"; export default Norn.page({ id:"receivables", title:"Receivables", source:Order, accent:"norn", view:[UI.metrics("received","due","unpaid"),UI.chart(),UI.orders("open"),UI.review()] })'},
    revision:{title:"Expected revision",type:"integer",description:"Zero for a new ID. To propose replacing a saved dashboard, use its listed revision and omit the dashboard- prefix from its ID."},
  },
}

const actions = {
  norn_pages:"listDestinations",
  norn_open_page:"navigateDestination",
  norn_order_metrics:"readOrderMetrics",
  norn_search_types:"searchTypes",
  norn_type_detail:"describeType",
  norn_dashboard:"describeDashboard",
  norn_preview_page:"proposePage",
} satisfies Record<Exclude<AgentTool,{source:"board"}>["name"],string>

export function admitAgents(dir:string, bindings:HostBindingProjection) {
  const result = admitDefinition(dir,"agents","studio","configure_agents","AgentCatalog",agentDefinition())
  const tools = result.facts.tools
  for (const tool of tools) {
    if (tool.source === "board") continue
    const matches = bindings.filter(b => b.id === tool.source && b.name === tool.source)
    const source = matches[0]
    if (matches.length !== 1 || !source || source.effect !== (tool.effect === "propose" ? "action" : "read") ||
        !source.surfaces.includes("preview") || source.surfaces.includes("web") === tool.preview_only)
      throw Error("Incompatible agent source " + tool.source)
  }
  return {...result,projection:tools}
}

export function projectAgents(template:string, tools:readonly AgentTool[], preview:boolean) {
  if (/^\s*tool\s/m.test(template)) throw Error("Unadmitted Exact tool")
  const exact = tools.filter(t => t.source !== "board")
  const visible = exact.filter(t => preview || !t.preview_only)
  const faces = Object.fromEntries(visible.map(t => [t.name,{title:t.title,doors:["web"],parameters:inputs[t.input]}]))
  for (const t of exact) {
    const handler = actions[t.name]
    const parameters = Object.keys(inputs[t.input]).map(key => key + (key === "revision" ? ": number" : ": string"))
    const signature = "  action " + handler + (parameters.length ? "(" + parameters.join(", ") + ")" : "") + "\n"
    if (template.split(signature).length !== 2) throw Error("Missing Exact handler " + handler)
    const guard = t.preview_only ? "agentPreview" + (t.effect === "propose" ? " and !pending(kept)" : "")
      : t.source === "orderBook" ? "agentReady and bookReady and b.connected"
      : t.source === "ontology" ? "agentReady and exploring and typesReady" : "agentReady"
    const consequence = t.effect === "read" ? "reads" : "writes closed"
    const result = t.effect === "propose"
      ? 'failed(proposedPage) ? "Preview refused" : match proposedPage { case some(p) => `dashboard-${p.id}`, case none => "Preview unavailable" }'
      : "agentReply"
    const failure = t.effect === "propose" ? "failed(proposedPage)" : t.input !== "none" ? "invalidDestination" : ""
    const declaration = [
      "  tool " + t.name + " " + consequence + " " + JSON.stringify(t.description) + " = " + handler,
      "    returns " + result,
      ...(failure ? ["    fails when " + failure] : []),
      "    available when " + guard,
    ].join("\n") + "\n"
    if (visible.includes(t)) template = template.replace(signature,() => declaration + signature)
  }
  const remote = tools.filter(t => t.remote).map(t => {
    const properties = Object.fromEntries(Object.entries(inputs[t.input]).map(([key,meta]) =>
      [key,{...meta,type:"string",minLength:1,
        maxLength:t.source === "board" && ["room","thread","after"].includes(key) ? boardValueLimit : 256}]))
    return { name:t.name,title:t.title,description:t.description,
      inputSchema:{type:"object",properties,required:Object.keys(properties),additionalProperties:false},
      annotations:{readOnlyHint:t.effect === "read",destructiveHint:false,openWorldHint:false} }
  })
  return {contract:template,faces,remote}
}
