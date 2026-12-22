import type { studioIntent } from "../exact/intent.ts"
import type { ruleValue, ruleView } from "../exact/rule-sentence.ts"
import type { ruleSheet } from "../exact/rule-grid.ts"
import type { layoutGraph } from "../exact/graph.ts"
import type { studioLayout } from "../exact/layout-preview.ts"
import { admitDefinition } from "./screen-admission.ts"
import type { HostBinding, Surface } from "../exact/bindings.ts"
import { renderedKinds } from "../exact/installed-views.ts"
import type { Cover, Surfaces } from "./coverage-admission.ts"

const preview: Surface[] = ["preview"]
const web: Surface[] = ["web"]
const all: Surface[] = ["preview","web","native"]
const t = "text" as const
const n = "number" as const
const b = "boolean" as const
const u = "unknown" as const
const intentArity: Required<Parameters<typeof studioIntent>>["length"] = 6
const ruleArity: Parameters<typeof ruleView>["length"] = 4
const ruleSheetArity: Parameters<typeof ruleSheet>["length"] = 6
const ruleValueArity: Parameters<typeof ruleValue>["length"] = 4
const graphArity: Required<Parameters<typeof layoutGraph>>["length"] = 2
const layoutArity: Required<Parameters<typeof studioLayout>>["length"] = 3

export type CoveredBinding = HostBinding & { covers: Cover[] }
const render = (...caps: string[]): Cover[] => caps.map(cap => ({ cap, mode: "render" }))

export const hostBindings: CoveredBinding[] = [
  {id:"studioLayout",name:"studioLayout",effect:"local",arity:layoutArity,min_arity:layoutArity,arguments:[u,u,t],surfaces:web,covers:[]},
  {id:"studioIntent",name:"studioIntent",effect:"local",arity:intentArity,min_arity:intentArity,arguments:[t,t,t,u,u,u],surfaces:web,covers:[]},
  {id:"drawGraph",name:"drawGraph",effect:"local",arity:graphArity,min_arity:graphArity,arguments:[u,n],surfaces:web,covers:[]},
  {id:"ruleView",name:"ruleView",effect:"local",arity:ruleArity,min_arity:ruleArity,arguments:[t,u,u,t],surfaces:web,covers:[]},
  {id:"ruleSheet",name:"ruleSheet",effect:"local",arity:ruleSheetArity,min_arity:ruleSheetArity,arguments:[t,u,u,u,u,b],surfaces:web,covers:[]},
  {id:"ruleValue",name:"ruleValue",effect:"local",arity:ruleValueArity,min_arity:ruleValueArity,arguments:[t,t,t,t],surfaces:web,covers:[]},
  {id:"studioAppFile",name:"studioAppFile",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:web,covers:[]},
  {id:"studioView",name:"studioView",effect:"read",arity:4,min_arity:4,arguments:[t,t,t,t],surfaces:web,covers:[]},
  {id:"studioEdit",name:"studioEdit",effect:"action",arity:6,min_arity:6,arguments:[t,t,t,t,t,u],surfaces:web,covers:[]},
  {id:"workInbox",name:"workInbox",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:web,covers:[]},
  {id:"workQueue",name:"workQueue",effect:"read",arity:4,min_arity:4,arguments:[t,t,t,u],surfaces:web,covers:render("property:receivables.BankCredit.entry_method")},
  {id:"loadPlan",name:"loadPlan",effect:"read",arity:3,min_arity:3,arguments:[t,t,t],surfaces:web,covers:[]},
  {id:"previewPlan",name:"previewPlan",effect:"read",arity:2,min_arity:2,arguments:[t,u],surfaces:web,covers:[]},
  {id:"previewBudget",name:"previewBudget",effect:"read",arity:2,min_arity:2,arguments:[t,u],surfaces:web,covers:[]},
  {id:"checkPlan",name:"checkPlan",effect:"read",arity:4,min_arity:4,arguments:[t,t,t,u],surfaces:web,covers:[]},
  {id:"actBudget",name:"actBudget",effect:"action",arity:6,min_arity:6,arguments:[t,t,t,u,t,t],surfaces:web,covers:[]},
  {id:"applyPlan",name:"applyPlan",effect:"action",arity:5,min_arity:5,arguments:[t,t,t,u,t],surfaces:web,covers:[]},
  {id:"checkStep",name:"checkStep",effect:"read",arity:6,min_arity:6,arguments:[t,t,t,t,u,t],surfaces:web,covers:[]},
  {id:"submitStep",name:"submitStep",effect:"action",arity:6,min_arity:6,arguments:[t,t,t,t,u,t],surfaces:web,covers:[]},
  {id:"chatList",name:"chatList",effect:"read",arity:4,min_arity:4,arguments:[t,t,t,t],surfaces:web,covers:[]},
  {id:"chatPage",name:"chatPage",effect:"read",arity:4,min_arity:4,arguments:[t,t,t,t],surfaces:web,covers:[]},
  {id:"chatAbout",name:"chatAbout",effect:"read",arity:4,min_arity:4,arguments:[t,t,t,t],surfaces:web,covers:[]},
  {id:"chatCard",name:"chatCard",effect:"read",arity:5,min_arity:5,arguments:[t,t,t,t,t],surfaces:web,covers:[]},
  {id:"chatAct",name:"chatAct",effect:"action",arity:5,min_arity:5,arguments:[t,t,t,t,u],surfaces:web,covers:[]},
  {id:"workNames",name:"workNames",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:web,covers:[]},
  {id:"workReturn",name:"workReturn",effect:"read",arity:6,min_arity:6,arguments:[t,t,t,t,t,u],surfaces:web,covers:[]},
  {id:"showProtected",name:"showProtected",effect:"action",arity:6,min_arity:6,arguments:[t,t,t,t,t,t],surfaces:web,covers:render("route:POST /v1/objects/{type}/{id}/reveal")},
  {id:"inspectImport",name:"inspectImport",effect:"read",arity:5,min_arity:5,arguments:[t,t,t,t,t],surfaces:web,covers:[]},
  {id:"recordImport",name:"recordImport",effect:"action",arity:6,min_arity:6,arguments:[t,t,t,t,t,t],surfaces:web,covers:[]},
  {id:"ontology",name:"ontology",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:["preview","web"],covers:[]},
  {id:"studioAccess",name:"studioAccess",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:web,covers:[]},
  {id:"workspaceMaps",name:"workspaceMaps",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:web,covers:[]},
  {id:"connectorCatalog",name:"connectorCatalog",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:["preview","web"],covers:[]},
  {id:"connectorRequirements",name:"connectorRequirements",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:web,covers:[]},
  {id:"connectorChange",name:"connectorChange",effect:"action",arity:5,min_arity:5,arguments:[t,t,t,t,t],surfaces:web,covers:[]},
  {id:"trySample",name:"trySample",effect:"action",arity:1,min_arity:1,arguments:[t],surfaces:web,covers:[]},
  {id:"profile",name:"profile",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:all,covers:[]},
  {id:"accounts",name:"accounts",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:web,covers:[]},
  {id:"organizationDirectory",name:"organizationDirectory",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:web,covers:[]},
  {id:"sessionChange",name:"sessionChange",effect:"action",arity:2,min_arity:2,arguments:[t,t],surfaces:web,covers:[]},
  {id:"selectOrganization",name:"selectOrganization",effect:"action",arity:2,min_arity:2,arguments:[t,t],surfaces:web,covers:[]},
  {id:"keepPage",name:"keepPage",effect:"action",arity:3,min_arity:3,arguments:[t,t,b],surfaces:preview,covers:[]},
  {id:"previewPage",name:"previewPage",effect:"action",arity:2,min_arity:2,arguments:[t,n],surfaces:preview,covers:[]},
  {id:"compose",name:"compose",effect:"action",arity:3,min_arity:3,arguments:[t,b,b],surfaces:preview,covers:[]},
  {id:"openDrawer",name:"openDrawer",effect:"action",arity:2,min_arity:2,arguments:[t,t],surfaces:preview,covers:[]},
  {id:"objectLinks",name:"objectLinks",effect:"read",arity:3,min_arity:3,arguments:[t,t,t],surfaces:web,covers:[]},
  {id:"evidence",name:"evidence",effect:"read",arity:5,min_arity:5,arguments:[t,t,t,t,n],surfaces:web,covers:[]},
  {id:"objectTimeline",name:"objectTimeline",effect:"read",arity:4,min_arity:4,arguments:[t,t,t,n],surfaces:web,covers:render("route:GET /v1/objects/{type}/{id}/lineage")},
  {id:"fieldLineage",name:"fieldLineage",effect:"read",arity:5,min_arity:5,arguments:[t,t,t,t,n],surfaces:web,covers:[]},
  {id:"automationCatalog",name:"automationCatalog",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:["preview","web"],covers:[]},
  {id:"startAutomationRun",name:"startAutomationRun",effect:"action",arity:3,min_arity:3,arguments:[t,t,t],surfaces:web,covers:[]},
  {id:"readAutomationRun",name:"readAutomationRun",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:web,covers:[]},
  {id:"proposeDashboard",name:"proposeDashboard",effect:"action",arity:2,min_arity:2,arguments:[t,t],surfaces:web,covers:[]},
  {id:"objects.2",name:"objects",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:["preview","web"],covers:render("route:GET /v1/objects/{type}","model.object","model.state","model.transition")},
  {id:"objects.3",name:"objects",effect:"read",arity:3,min_arity:3,arguments:[t,t,t],surfaces:["preview","web"],covers:[]},
  {id:"objects.4",name:"objects",effect:"read",arity:4,min_arity:4,arguments:[t,t,t,t],surfaces:["preview","web"],covers:render("route:GET /v1/objects/{type}/{id}")},
  {id:"cards",name:"cards",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:["preview","web"],covers:[]},
  {id:"reviewLookup",name:"reviewLookup",effect:"local",arity:2,min_arity:2,arguments:[u,t],surfaces:web,covers:[]},
  {id:"installedViews",name:"installedViews",effect:"read",arity:3,min_arity:3,arguments:[t,t,t],surfaces:web,covers:render("route:GET /v1/definitions","route:GET /v1/views/{viewId}","model.marking")},
  {id:"reportEvidence",name:"reportEvidence",effect:"read",arity:3,min_arity:3,arguments:[t,t,t],surfaces:web,covers:[]},
  {id:"checkReport",name:"checkReport",effect:"read",arity:5,min_arity:5,arguments:[t,t,t,t,t],surfaces:web,covers:[]},
  {id:"saveReport",name:"saveReport",effect:"action",arity:6,min_arity:6,arguments:[t,t,t,t,t,t],surfaces:web,covers:[]},
  {id:"saved",name:"saved",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:["preview","web"],covers:[]},
  {id:"compareInputs",name:"compareInputs",effect:"local",arity:2,min_arity:2,arguments:[u,u],surfaces:all,covers:[]},
  {id:"checkSheet",name:"checkSheet",effect:"local",arity:3,min_arity:3,arguments:[u,u,u],surfaces:all,covers:[]},
  {id:"setOrderFlag",name:"setOrderFlag",effect:"action",arity:3,min_arity:3,arguments:[t,n,b],surfaces:preview,covers:[]},
  {id:"localScreens",name:"localScreens",effect:"read",arity:0,min_arity:0,arguments:[],surfaces:preview,covers:[]},
  {id:"orderBook",name:"orderBook",effect:"read",arity:2,min_arity:2,arguments:[t,b],surfaces:all,covers:[]},
  {id:"catalog",name:"catalog",effect:"read",arity:0,min_arity:0,arguments:[],surfaces:all,covers:[]},
]

export const hostOperations: HostBinding[] = hostBindings.map(({covers:_,...operation}) => operation)

export function coverageSurfaces(projection:readonly HostBinding[] = hostOperations): Surfaces {
  const covers = new Map(hostBindings.map(binding => [binding.id,binding.covers]))
  return { bindings:projection.map(binding => ({...binding,covers:covers.get(binding.id) ?? []})),
    renderers:[{binding:"installedViews",families:["model.view"],kinds:renderedKinds}] }
}

export function admitBindings(dir:string) {
  const facts = { operations:hostOperations }
  const admitted = admitDefinition(dir,"bindings","studio","configure_bindings","BindingCatalog",facts)
  return { ...admitted, projection:admitted.facts.operations as HostBinding[] }
}
