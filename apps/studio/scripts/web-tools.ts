import { readFileSync, renameSync, writeFileSync } from "node:fs"
import { join } from "node:path"

export function webTools(preview:boolean) {
  const face = (title:string, parameters: Record<string,{title:string;description:string;type?:"integer"}> = {}) =>
    ({title,doors:["web"],parameters})
  return {
    norn_pages:face("List accessible pages"),
    norn_open_page:face("Open a page",{
      destination:{title:"Page ID",description:"The exact destination ID returned by norn_pages, without a URL."},
    }),
    norn_order_metrics:face("Read purchase order totals"),
    ...(preview ? {
      norn_dashboard:face("Describe dashboard",{
        destination:{title:"Dashboard ID",description:"The full dashboard- ID returned by norn_pages."},
      }),
      norn_preview_page:face("Preview a dashboard for review",{
        source:{title:"Page declaration",description:'Complete TypeScript with these imports and a default export. Example: import { Norn } from "@norn/authoring/v2"; import { Order } from "./purchasing.norn.ts"; import { UI } from "./screens.ts"; export default Norn.page({ id:"receivables", title:"Receivables", source:Order, accent:"norn", view:[UI.metrics("received","due","unpaid"),UI.chart(),UI.orders("open"),UI.review()] })'},
        revision:{title:"Expected revision",type:"integer",description:"Zero for a new ID. To propose replacing a saved dashboard, use its listed revision and omit the dashboard- prefix from its ID."},
      }),
    } : {}),
  }
}

if (import.meta.main) {
  const dir = process.argv[2]!
  const path = join(dir,"app.json")
  const manifest = JSON.parse(readFileSync(path,"utf8"))
  const tools = webTools(process.argv[3] === "pack")
  const contract = readFileSync(join(dir,"app.contract"),"utf8")
  for (const id of Object.keys(tools)) {
    if (!contract.includes("  tool " + id + " ")) throw Error("Missing Exact tool " + id)
  }
  manifest.intents = {...manifest.intents,tools}
  writeFileSync(path+".tmp",JSON.stringify(manifest,null,2)+"\n")
  renameSync(path+".tmp",path)
}
