import { projectOf, dutyOf, projectionOf } from "./studio-ontology.ts"
import assert from "node:assert/strict"
import type { AppDesign, Blueprint, SharedPage } from "../exact/blueprint.ts"
import type { StudioPanel } from "../exact/studio-view.ts"
import { checkSurfaces, surfaces } from "./studio-surfaces.ts"
import { makeDesign, checkAccessChange } from "./studio-project.ts"
import { form } from "./studio-form.ts"
import { resolve } from "node:path"
import { admitSurfaces, checkNativeSources, readStudioSources } from "./studio-native-gate.ts"
import { takeWaivers } from "./studio-ui-gates.ts"

const { waivers, rest } = takeWaivers(import.meta.main ? process.argv.slice(2) : [])
assert.deepEqual(rest,[])
admitSurfaces(checkNativeSources(await readStudioSources(resolve(import.meta.dir,".."))),waivers.allowOmittedStudioSurfaces)

const memberIds=["alex","sam","kim"]
const people=memberIds.map(id=>({id,name:id}))
const editor={id:"alex",publish:true,assign:true}
const panelFor=(app:AppDesign):StudioPanel=>({
  app:app.id,section:"surfaces",item:"+",stamp:"test",release:"Unpublished",state:"Private draft",stale:false,saved:true,
  apps:[],tools:[],title:"",caption:"",group:"",rows:[],heading:"",description:"",fields:[],controls:[],notes:[],
  review:"",testing:"",matrices:[],graphs:[],layouts:[],terms:[],vocabulary:[],
})
function appDesign():AppDesign {
  const app=makeDesign("records","Leave requests","People","leave-requests")
  app.model.fields.push({key:"days",label:"Days",kind:"int",required:true})
  app.model.roles=[{key:"editor",label:"Editor",create:true,edit:true},{key:"reviewer",label:"Reviewer",create:false,edit:false}]
  app.model.initial="draft"
  app.model.steps=[{key:"submit",label:"Submit",from:"draft",to:"pending",role:"reviewer",independent:true}]
  app.views=[{key:"awaiting_review",label:"Awaiting review",stage:"pending",combine:"all",conditions:[]}]
  app.blocks=[
    {key:"days_total",label:"Requested days",kind:"total",field:"days",stage:"",text:""},
    {key:"how_to",label:"Review guidance",kind:"instruction",field:"",stage:"pending",text:"Check the dates."},
  ]
  return app
}
function page(_app:AppDesign,overrides:Partial<SharedPage>={}):SharedPage {
  return {id:"my-approvals",title:"My approvals",space:"People",accent:"indigo",icon:"checkmark",size:12,
    role:"reviewer",view:"awaiting_review",titleField:"name",summaryField:"days",blocks:["how_to","days_total"],...overrides}
}
function projectWith(app:AppDesign):Blueprint {
  const project=projectOf([app],[{user:"sam",duty:dutyOf(app,"editor")}])
  project.groups=[{key:"review_team",label:"Review team",members:["kim"],duties:[dutyOf(app,"reviewer")]}]
  return project
}

const app=appDesign()
app.surfaces=[page(app)]
const project=projectWith(app)
checkSurfaces(project)
assert.equal(app.surfaces[0]?.blocks.length,2)
const author={...editor,assign:false}
const changeVisibility=(surfaces:SharedPage[])=>checkAccessChange(project,{...project,apps:[{...app,surfaces}]},author)
assert.doesNotThrow(()=>changeVisibility([page(app,{title:"Assigned reviews",accent:"violet"})]))
for (const pages of [[],[page(app,{role:""})],[page(app,{role:"editor"})],[page(app,{id:"new-approvals"})]])
  assert.throws(()=>changeVisibility(pages),/permission to assign duties/)
const limited=form(panelFor(app))
surfaces(limited,{app,project,people,editor:author,dir:""})
assert(!limited.panel.rows.some(row=>row.id==="+"))
assert(!limited.panel.controls.some(button=>button.id==="remove"))
assert.equal(limited.panel.item,"my-approvals")
assert.deepEqual(limited.panel.fields.find(field=>field.key==="role")?.options.map(item=>item.id),["reviewer"])
await assert.rejects(limited.submit({command:"save",digest:"",values:limited.panel.fields.map(field=>field.key==="role"?"":field.value)}),/Check the value of role/)
for (const [invalid,message] of [
  [page(app,{id:app.id}),/distinct route/],
  [page(app,{title:app.title}),/distinct title/],
  [page(app,{role:"missing"}),/existing object permission/],
  [page(app,{view:"missing"}),/saved view/],
  [page(app,{titleField:"missing"}),/refer to a field/],
  [page(app,{summaryField:"missing"}),/refer to a field/],
  [page(app,{blocks:["removed"]}),/saved blocks/],
  [page(app,{blocks:["how_to","how_to"]}),/distinct existing page blocks/],
  [page(app,{space:"Studio"}),/distinct name/],
  [({...page(app),unsafe:true} as unknown as SharedPage),/unsupported or missing property/],
] as Array<[SharedPage,RegExp]>) {
  assert.throws(()=>checkSurfaces({...project,apps:[{...app,surfaces:[invalid]}]}),message)
}
assert.throws(()=>checkSurfaces({...project,apps:[{...app,surfaces:Array.from({length:24},(_,index)=>page(app,{id:"shared-"+index,title:"Shared "+index}))}]}),/24 app and shared page routes/)
assert.doesNotThrow(()=>checkSurfaces({...project,apps:[{...app,surfaces:Array.from({length:23},(_,index)=>page(app,{id:"shared-"+index,title:"Shared "+index}))}]}))

const panel=panelFor(app),formForApp=form(panel)
surfaces(formForApp,{app,project,people,editor,dir:"",} as Parameters<typeof surfaces>[1])
assert.equal(panel.fields.filter(field=>field.key.startsWith("block")).length,2,"only existing blocks receive ordering controls")
assert.deepEqual(panel.fields.find(field=>field.key==="titleField")?.options.map(option=>option.id),["","name","days"],"a shared page can title records with any model field")
assert(panel.notes.some(note=>note.includes("Current audience · 2 assigned people")),"audience count includes group and direct assignments")
assert(panel.notes.some(note=>note.includes("company_leave_requests.Record")),"the shared page names its canonical source object")
const values=panel.fields.map(field=>({
  title:"My queue",id:"",space:"Team",accent:"indigo",icon:"list",size:"10",role:"reviewer",view:"awaiting_review",
  titleField:"name",summaryField:"days",block1:"days_total",block2:"how_to",
}[field.key] ?? field.value))
await formForApp.submit({command:"save",digest:"",values})
const created=app.surfaces?.find(surface=>surface.id==="my-queue")
assert.equal(created?.role,"reviewer")
assert.deepEqual(created?.blocks,["days_total","how_to"])
checkSurfaces(project)

const template=makeDesign("cash-count","Cash count","Finance","")
template.surfaces=[page(template,{id:"cash-review",title:"Cash review",role:"supervisor",view:"",titleField:"",summaryField:"",blocks:[]})]
checkSurfaces(projectOf([template],[{user:"kim",duty:dutyOf(template,"supervisor")}]))
assert.throws(()=>checkSurfaces(projectOf([{...template,surfaces:[page(template,{id:"bad-template",title:"Invalid page",role:"supervisor",view:"today"})]}])),/record-only/)

const duplicates=projectWith(appDesign())
duplicates.apps.push({...projectionOf(appDesign()),space:"Finance",id:"other-leaves"})
assert.throws(()=>checkSurfaces(duplicates),/distinct title/)
process.stdout.write("Native Studio surfaces are present. Shared page checks passed for typed source, audience counts, existing duties and record fields, template limits, unique routes and titles, and save/remove-safe drafts.\n")
