import type { studioIntent } from "../exact/intent.ts"
import type { QueueInput } from "../exact/work-actions.ts"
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
const queueArity: QueueInput["length"] = 6
const intentArity: Required<Parameters<typeof studioIntent>>["length"] = 6
const layoutArity: Required<Parameters<typeof studioLayout>>["length"] = 3

export type CoveredBinding = HostBinding & { covers: Cover[] }
const render = (...caps: string[]): Cover[] => caps.map(cap => ({ cap, mode: "render" }))

export const hostBindings: CoveredBinding[] = [
  {id:"studioLayout",name:"studioLayout",effect:"local",arity:layoutArity,min_arity:layoutArity,arguments:[u,u,t],surfaces:web,covers:[]},
  {id:"studioIntent",name:"studioIntent",effect:"local",arity:intentArity,min_arity:intentArity,arguments:[t,t,t,u,u,u],surfaces:web,covers:[]},
  {id:"studioAppFile",name:"studioAppFile",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:web,covers:[]},
  {id:"studioView",name:"studioView",effect:"read",arity:4,min_arity:4,arguments:[t,t,t,t],surfaces:web,
    covers:render("route:POST /v1/cell/definitions:change","wire:ApprovalRuleKind/approvals")},
  {id:"studioEdit",name:"studioEdit",effect:"action",arity:6,min_arity:6,arguments:[t,t,t,t,t,u],surfaces:web,
    covers:render("route:POST /v1/cell/definitions:propose","route:POST /v1/cell/definitions:approve","route:POST /v1/cell/definitions:abort",
      "route:POST /v1/cell/clock:advance","route:POST /v1/cell/definitions:rebase","wire:NotRun/notPermitted","wire:NotRun/postsToLedger","wire:NotRun/refused",
      "route:POST /v1/cell/personal:state","route:POST /v1/cell/personal:erase","route:POST /v1/cell/personal:keep","route:POST /v1/cell/personal:recheck",
      ...["empty","kept","suspended","destroying","destroyed","erased"].map(state=>"wire:PersonalTextState/"+state))},
  {id:"roomLive",name:"roomLive",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:web,covers:[]},
  {id:"roomPane",name:"roomPane",effect:"read",arity:3,min_arity:3,arguments:[t,t,t],surfaces:web,covers:[]},
  {id:"roomChange",name:"roomChange",effect:"action",arity:6,min_arity:6,arguments:[t,t,t,t,n,t],surfaces:web,covers:[]},
  {id:"roomInbox",name:"roomInbox",effect:"read",arity:5,min_arity:5,arguments:[t,t,t,n,t],surfaces:web,
    covers:render("route:GET /v1/activity","wire:Attribution/recorded","wire:Attribution/none","wire:Attribution/unclear",
      "wire:ChangeKind/created","wire:ChangeKind/changed")},
  {id:"roomAction",name:"roomAction",effect:"action",arity:6,min_arity:6,arguments:[t,t,t,t,t,t],surfaces:web,covers:[]},
  {id:"workDirectory",name:"workDirectory",effect:"read",arity:4,min_arity:4,arguments:[t,t,t,b],surfaces:web,covers:[]},
  {id:"workActivity",name:"workActivity",effect:"read",arity:3,min_arity:3,arguments:[t,t,t],surfaces:web,
    covers:render("route:GET /v1/activity","route:GET /v1/cell/timers","wire:Attribution/recorded","wire:Attribution/none",
      "wire:Attribution/unclear","wire:ChangeKind/created","wire:ChangeKind/changed")},
  {id:"workStream",name:"workStream",effect:"read",arity:3,min_arity:3,arguments:[t,t,t],surfaces:web,covers:[]},
  {id:"intentHints",name:"intentHints",effect:"local",arity:2,min_arity:2,arguments:[t,u],surfaces:web,covers:[]},
  {id:"workInbox",name:"workInbox",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:web,covers:[]},
  {id:"workQueue",name:"workQueue",effect:"read",arity:queueArity,min_arity:queueArity,arguments:[t,t,t,t,n,t],surfaces:web,covers:[]},
  {id:"checkStep",name:"checkStep",effect:"read",arity:6,min_arity:6,arguments:[t,t,t,t,u,t],surfaces:web,covers:[]},
  {id:"submitStep",name:"submitStep",effect:"action",arity:6,min_arity:6,arguments:[t,t,t,t,u,t],surfaces:web,covers:[]},
  {id:"showProtected",name:"showProtected",effect:"action",arity:5,min_arity:5,arguments:[t,t,t,t,t],surfaces:web,covers:render("route:POST /v1/objects/{type}/{id}/reveal","route:POST /v1/views/reveal")},
  {id:"inspectImport",name:"inspectImport",effect:"read",arity:5,min_arity:5,arguments:[t,t,t,t,t],surfaces:web,covers:[]},
  {id:"recordImport",name:"recordImport",effect:"action",arity:6,min_arity:6,arguments:[t,t,t,t,t,t],surfaces:web,covers:[]},
  {id:"ontology",name:"ontology",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:["preview","web"],covers:[]},
  {id:"studioAccess",name:"studioAccess",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:web,covers:render("wire:NornIrArtifactKind/membership")},
  {id:"workspaceMaps",name:"workspaceMaps",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:web,covers:[]},
  {id:"connectorCatalog",name:"connectorCatalog",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:["preview","web"],covers:[]},
  {id:"connectorRequirements",name:"connectorRequirements",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:web,covers:[]},
  {id:"connectorChange",name:"connectorChange",effect:"action",arity:5,min_arity:5,arguments:[t,t,t,t,t],surfaces:web,covers:[]},
  {id:"trySample",name:"trySample",effect:"action",arity:1,min_arity:1,arguments:[t],surfaces:web,covers:[]},
  {id:"profile",name:"profile",effect:"read",arity:0,min_arity:0,arguments:[],surfaces:all,covers:[]},
  {id:"profile.1",name:"profile",effect:"read",arity:1,min_arity:1,arguments:[t],surfaces:all,covers:[]},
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
  {id:"automationCatalog",name:"automationCatalog",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:["preview","web"],covers:render("route:GET /v1/cell/timers")},
  {id:"startAutomationRun",name:"startAutomationRun",effect:"action",arity:3,min_arity:3,arguments:[t,t,t],surfaces:web,covers:[]},
  {id:"readAutomationRun",name:"readAutomationRun",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:web,covers:[]},
  {id:"proposeDashboard",name:"proposeDashboard",effect:"action",arity:2,min_arity:2,arguments:[t,t],surfaces:web,covers:[]},
  {id:"objects.2",name:"objects",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:["preview","web"],covers:render("route:GET /v1/objects/{type}","model.object","model.state","model.transition")},
  {id:"objects.3",name:"objects",effect:"read",arity:3,min_arity:3,arguments:[t,t,t],surfaces:["preview","web"],covers:[]},
  {id:"objects.4",name:"objects",effect:"read",arity:4,min_arity:4,arguments:[t,t,t,t],surfaces:["preview","web"],covers:render("route:GET /v1/objects/{type}/{id}")},
  {id:"cards",name:"cards",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:["preview","web"],covers:[]},
  {id:"reviewLookup",name:"reviewLookup",effect:"local",arity:2,min_arity:2,arguments:[u,t],surfaces:web,covers:[]},
  {id:"installedViews",name:"installedViews",effect:"read",arity:3,min_arity:3,arguments:[t,t,t],surfaces:web,covers:render("route:GET /v1/definitions","route:GET /v1/labels","route:GET /v1/views/{viewId}","route:POST /v1/goals/{goalId}/evaluate","model.marking")},
  {id:"reportEvidence",name:"reportEvidence",effect:"read",arity:3,min_arity:3,arguments:[t,t,t],surfaces:web,covers:[]},
  {id:"checkReport",name:"checkReport",effect:"read",arity:5,min_arity:5,arguments:[t,t,t,t,t],surfaces:web,covers:[]},
  {id:"saveReport",name:"saveReport",effect:"action",arity:6,min_arity:6,arguments:[t,t,t,t,t,t],surfaces:web,covers:[]},
  {id:"saved",name:"saved",effect:"read",arity:2,min_arity:2,arguments:[t,t],surfaces:["preview","web"],covers:[]},
  {id:"compareInputs",name:"compareInputs",effect:"local",arity:2,min_arity:2,arguments:[u,u],surfaces:all,covers:[]},
  {id:"checkSheet",name:"checkSheet",effect:"local",arity:3,min_arity:3,arguments:[u,u,u],surfaces:all,covers:[]},
  {id:"provenanceWeave",name:"provenanceWeave",effect:"local",arity:3,min_arity:3,arguments:[t,t,t],surfaces:all,covers:[]},
  {id:"pipelineShowcase",name:"pipelineShowcase",effect:"local",arity:3,min_arity:3,arguments:[t,t,t],surfaces:all,covers:[]},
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

export function admitBindings(dir:string, operations = hostOperations) {
  if (!operations.length || operations.length > 64 || new Set(operations.map(op => op.id)).size !== operations.length)
    throw Error("Invalid binding catalog")
  const batch = (rows:HostBinding[]) => admitDefinition(dir,"bindings","studio","configure_bindings","BindingCatalog",{operations:rows})
  const first = batch(operations.slice(0,32))
  const batches = operations.length > 32 ? [first,batch(operations.slice(32))] : [first]
  if (batches.some(item => item.policy !== first.policy)) throw Error("Binding policy changed")
  return {policy:first.policy, laws:first.laws, receipt:batches.map(item => item.receipt),
    projection:batches.flatMap(item => item.facts.operations)}
}
