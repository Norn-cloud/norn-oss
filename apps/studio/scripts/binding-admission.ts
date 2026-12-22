import type { studioIntent } from "../exact/intent.ts"
import type { ruleValue, ruleView } from "../exact/rule-sentence.ts"
import type { layoutGraph } from "../exact/graph.ts"
import type { studioLayout } from "../exact/layout-preview.ts"
import { admitDefinition } from "./screen-admission.ts"
import type { HostBinding, Surface } from "../exact/bindings.ts"

const preview: Surface[] = ["preview"]
const web: Surface[] = ["web"]
const all: Surface[] = ["preview","web","native"]
const t = "text" as const
const n = "number" as const
const b = "boolean" as const
const u = "unknown" as const
const intentArity: Required<Parameters<typeof studioIntent>>["length"] = 6
const ruleArity: Parameters<typeof ruleView>["length"] = 4
const ruleValueArity: Parameters<typeof ruleValue>["length"] = 4
const graphArity: Required<Parameters<typeof layoutGraph>>["length"] = 2
const layoutArity: Required<Parameters<typeof studioLayout>>["length"] = 3

export const hostOperations: HostBinding[] = [
  {id:"drawGraph",name:"drawGraph",effect:"local",arity:graphArity,min_arity:graphArity,arguments:[u,n],surfaces:web},
  {id:"studioLayout",name:"studioLayout",effect:"local",arity:layoutArity,min_arity:layoutArity,arguments:[u,u,t],surfaces:web},
  {id:"studioIntent",name:"studioIntent",effect:"local",arity:intentArity,min_arity:intentArity,arguments:[t,t,t,u,u,u],surfaces:web},
  {id:"ruleView",name:"ruleView",effect:"local",arity:ruleArity,min_arity:ruleArity,arguments:[t,u,u,t],surfaces:web},
  {id:"ruleValue",name:"ruleValue",effect:"local",arity:ruleValueArity,min_arity:ruleValueArity,arguments:[t,t,t,t],surfaces:web},
  {id:"studioAppFile",name:"studioAppFile",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:web},
  {id:"studioView",name:"studioView",effect:"read",arity:4,min_arity:4,arguments:[t,t,t,t],surfaces:web},
  {id:"studioEdit",name:"studioEdit",effect:"action",arity:6,min_arity:6,arguments:[t,t,t,t,t,u],surfaces:web},
  {id:"workInbox",name:"workInbox",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:web},
  {id:"workQueue",name:"workQueue",effect:"read",arity:4,min_arity:4,arguments:[t,t,t,u],surfaces:web},
  {id:"checkStep",name:"checkStep",effect:"read",arity:6,min_arity:6,arguments:[t,t,t,t,u,t],surfaces:web},
  {id:"submitStep",name:"submitStep",effect:"action",arity:6,min_arity:6,arguments:[t,t,t,t,u,t],surfaces:web},
  {id:"workReturn",name:"workReturn",effect:"read",arity:6,min_arity:6,arguments:[t,t,t,t,t,u],surfaces:web},
  {id:"reportedProblems",name:"reportedProblems",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:web},
  {id:"reportProblem",name:"reportProblem",effect:"action",arity:3,min_arity:3,arguments:[t,t,t],surfaces:web},
  {id:"showProtected",name:"showProtected",effect:"action",arity:6,min_arity:6,arguments:[t,t,t,t,t,t],surfaces:web},
  {id:"inspectImport",name:"inspectImport",effect:"read",arity:5,min_arity:5,arguments:[t,t,t,t,t],surfaces:web},
  {id:"recordImport",name:"recordImport",effect:"action",arity:6,min_arity:6,arguments:[t,t,t,t,t,t],surfaces:web},
  {id:"ontology",name:"ontology",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:["preview","web"]},
  {id:"studioAccess",name:"studioAccess",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:web},
  {id:"workspaceMaps",name:"workspaceMaps",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:web},
  {id:"connectorCatalog",name:"connectorCatalog",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:["preview","web"]},
  {id:"connectorRequirements",name:"connectorRequirements",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:web},
  {id:"connectorChange",name:"connectorChange",effect:"action",arity:5,min_arity:5,arguments:[t,t,t,t,t],surfaces:web},
  {id:"trySample",name:"trySample",effect:"action",arity:1,min_arity:1,arguments:[t],surfaces:web},
  {id:"profile",name:"profile",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:all},
  {id:"accounts",name:"accounts",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:web},
  {id:"organizationDirectory",name:"organizationDirectory",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:web},
  {id:"sessionChange",name:"sessionChange",effect:"action",arity:2,min_arity:2,arguments:[t,t],surfaces:web},
  {id:"selectOrganization",name:"selectOrganization",effect:"action",arity:2,min_arity:2,arguments:[t,t],surfaces:web},
  {id:"keepPage",name:"keepPage",effect:"action",arity:3,min_arity:3,arguments:[t,t,b],surfaces:preview},
  {id:"previewPage",name:"previewPage",effect:"action",arity:2,min_arity:2,arguments:[t,n],surfaces:preview},
  {id:"compose",name:"compose",effect:"action",arity:3,min_arity:3,arguments:[t,b,b],surfaces:preview},
  {id:"openDrawer",name:"openDrawer",effect:"action",arity:2,min_arity:2,arguments:[t,t],surfaces:preview},
  {id:"objectLinks",name:"objectLinks",effect:"read",arity:3,min_arity:3,arguments:[t,t,t],surfaces:web},
  {id:"evidence",name:"evidence",effect:"read",arity:5,min_arity:5,arguments:[t,t,t,t,n],surfaces:web},
  {id:"objectTimeline",name:"objectTimeline",effect:"read",arity:4,min_arity:4,arguments:[t,t,t,n],surfaces:web},
  {id:"fieldLineage",name:"fieldLineage",effect:"read",arity:5,min_arity:5,arguments:[t,t,t,t,n],surfaces:web},
  {id:"automationCatalog",name:"automationCatalog",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:["preview","web"]},
  {id:"startAutomationRun",name:"startAutomationRun",effect:"action",arity:3,min_arity:3,arguments:[t,t,t],surfaces:web},
  {id:"readAutomationRun",name:"readAutomationRun",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:web},
  {id:"proposeDashboard",name:"proposeDashboard",effect:"action",arity:2,min_arity:2,arguments:[t,t],surfaces:web},
  {id:"objects.2",name:"objects",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:["preview","web"]},
  {id:"objects.3",name:"objects",effect:"read",arity:3,min_arity:3,arguments:[t,t,t],surfaces:["preview","web"]},
  {id:"objects.4",name:"objects",effect:"read",arity:4,min_arity:4,arguments:[t,t,t,t],surfaces:["preview","web"]},
  {id:"cards",name:"cards",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:["preview","web"]},
  {id:"reviewLookup",name:"reviewLookup",effect:"local",arity:2,min_arity:2,arguments:[u,t],surfaces:web},
  {id:"installedViews",name:"installedViews",effect:"read",arity:3,min_arity:3,arguments:[t,t,t],surfaces:web},
  {id:"viewRow",name:"viewRow",effect:"read",arity:4,min_arity:4,arguments:[t,t,t,u],surfaces:web},
  {id:"reportEvidence",name:"reportEvidence",effect:"read",arity:3,min_arity:3,arguments:[t,t,t],surfaces:web},
  {id:"checkReport",name:"checkReport",effect:"read",arity:5,min_arity:5,arguments:[t,t,t,t,t],surfaces:web},
  {id:"saveReport",name:"saveReport",effect:"action",arity:6,min_arity:6,arguments:[t,t,t,t,t,t],surfaces:web},
  {id:"compareInputs",name:"compareInputs",effect:"local",arity:2,min_arity:2,arguments:[u,u],surfaces:all},
  {id:"checkSheet",name:"checkSheet",effect:"local",arity:3,min_arity:3,arguments:[u,u,u],surfaces:all},
  {id:"setOrderFlag",name:"setOrderFlag",effect:"action",arity:3,min_arity:3,arguments:[t,n,b],surfaces:preview},
  {id:"localScreens",name:"localScreens",effect:"read",arity:0,min_arity:0,arguments:[],surfaces:preview},
  {id:"orderBook",name:"orderBook",effect:"read",arity:2,min_arity:2,arguments:[t,b],surfaces:all},
  {id:"catalog",name:"catalog",effect:"read",arity:0,min_arity:0,arguments:[],surfaces:all},
]

export function admitBindings(dir:string) {
  const facts = { operations:hostOperations }
  const admitted = admitDefinition(dir,"bindings","studio","configure_bindings","BindingCatalog",facts)
  return { ...admitted, projection:admitted.facts.operations as HostBinding[] }
}
